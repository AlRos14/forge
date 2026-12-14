import type {
  HumanDecisionResponse,
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  ReviewFindingResponse,
  TaskCoordinationOverviewResponse,
  TaskCoordinationPlanResponse,
  TaskCoordinationRequestKind,
  TaskCoordinationRequestResponse,
  TaskCoordinationTeamRoleResponse,
  TaskDispatchIntentResponse,
  TaskReworkAutomationIntentResponse,
  WorkUnitResponse,
} from '@/types/generated'
import {
  deriveReviewFindingsProjection,
  type ReviewFindingsDataState,
  type ReviewFindingsProjection,
} from './task-review-triage'

export type CoordinationActionKind =
  | 'authorize'
  | 'request'
  | 'approve'
  | 'materialize'
  | 'resume'
  | 'revoke'
  | 'manual'
  | 'wait'
  | 'blocked'
  | 'done'

export type CoordinationNextAction = {
  summary: string
  detail: string
  owner: string
  kind: CoordinationActionKind
  tone: 'action' | 'wait' | 'blocked' | 'done' | 'info'
}

const blockerLabels: Record<string, string> = {
  'coordination.authorization_revoked':
    'Coordination authorization is revoked. Existing plans and WorkUnits are preserved.',
  'coordination.authorization_stale':
    'The saved Task team changed. Review the team and authorize coordination again.',
  'coordination.budget_exhausted':
    'The Task preparation-turn limit is exhausted. Forge will not accept another automatic turn.',
  'coordination.coordinator_capability_missing':
    'The selected role no longer has orchestration capability.',
  'coordination.coordinator_missing':
    'No Agent coordinator is saved for this Task. Choose one with orchestration capability.',
  'coordination.coordinator_not_member':
    'The saved coordinator is no longer an active member of its Task role.',
  'coordination.not_authorized':
    'Your current Project role cannot change this Task team or coordination.',
  'coordination.paused':
    'The Task is paused. Materialization and task launch wait for resume; an already-running read-only turn may finish.',
  'coordination.task_cancelled':
    'The Task is cancelled. No new preparation turn, materialization, or dispatch will be admitted.',
  'coordination.orchestrator_failure':
    'A coordinator turn failed and no later durable progress has resolved it.',
  'integration.pending':
    'Completed work is waiting for its exact integration into the Task branch.',
  'integration.running': 'Integration of completed work is running.',
  'integration.failed':
    'Integration of completed work failed. Resolve the exact failure before retrying.',
  'integration.conflict':
    'Integration of completed work conflicted. Resolve the exact conflict before retrying.',
  'integration.rejected':
    'Integration of completed work was rejected. Review the exact reason before retrying.',
}

const exactCoordinationBlockerCodes = new Set([
  'review.checkpoint.pending',
  'coordination.orchestrator_failure',
  'integration.pending',
  'integration.running',
  'integration.failed',
  'integration.conflict',
  'integration.rejected',
])

const dispatchLabels: Record<TaskDispatchIntentResponse['state'], string> = {
  idle: 'No dispatch intent',
  running: 'Dispatch accepting work',
  paused: 'Dispatch paused',
  cancelled: 'Dispatch cancelled',
}

export function readableCoordinationCode(code: string, message?: string | null): string {
  if (exactCoordinationBlockerCodes.has(code) && message?.trim()) return message.trim()
  return (
    blockerLabels[code] ??
    (code.replaceAll('.', ' ').replaceAll('_', ' ').trim() || 'Coordination blocker')
  )
}

const conciseBlockerLabels: Record<string, string> = {
  'coordination.authorization_revoked':
    'Coordination authorization is revoked; existing plans and work are preserved.',
  'coordination.authorization_stale':
    'The saved Task team changed; coordination needs reauthorization.',
  'coordination.budget_exhausted': 'The preparation-turn limit is reached.',
  'coordination.coordinator_capability_missing':
    'The coordinator role no longer has orchestration capability.',
  'coordination.coordinator_missing': 'No Agent coordinator is saved for this Task.',
  'coordination.coordinator_not_member':
    'The saved coordinator is no longer an active Task member.',
  'coordination.not_authorized': 'Your Project role cannot change this coordination.',
  'coordination.paused': 'Task dispatch is paused; new work waits for resume.',
  'coordination.task_cancelled': 'The Task is cancelled; no new work is admitted.',
  'coordination.orchestrator_failure': 'The last coordinator turn failed.',
  'review.checkpoint.pending': 'Waiting for prerequisite range checkpoints to be reviewed.',
  'integration.pending': 'Completed work is waiting for integration.',
  'integration.running': 'Integration of completed work is running.',
  'integration.failed': 'Integration of completed work failed.',
  'integration.conflict': 'Integration of completed work conflicted.',
  'integration.rejected': 'Integration of completed work was rejected.',
}

const uuidPattern = /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi

function firstSentence(value: string): string {
  const normalized = value
    .replaceAll(uuidPattern, 'a recorded reference')
    .replace(/\s+/g, ' ')
    .trim()
  const sentence = normalized.split(/(?<=[.!?])\s+/)[0] ?? normalized
  return sentence.length > 180 ? `${sentence.slice(0, 177).trimEnd()}…` : sentence
}

/** Short, non-technical blocker text for the current-action area. */
export function conciseCoordinationBlocker(code: string, message?: string | null): string {
  const known = conciseBlockerLabels[code]
  if (known) return known
  if (message?.trim()) return firstSentence(message)
  return readableCoordinationCode(code)
}

/** Short blocker text for projections that only carry a message string. */
export function conciseBlockerText(message: string): string {
  return firstSentence(message)
}

export function coordinationRoleLabel(role: TaskCoordinationTeamRoleResponse): string {
  return role.display_label?.trim() || role.role.replaceAll('_', ' ')
}

export function dispatchStateLabel(state: TaskDispatchIntentResponse['state']): string {
  return dispatchLabels[state]
}

export function isTurnBudgetExhausted(overview: TaskCoordinationOverviewResponse): boolean {
  return overview.max_turns > 0 && overview.turn_count >= overview.max_turns
}

export function isProjectBatchScopedCoordination(
  overview: TaskCoordinationOverviewResponse,
): boolean {
  return overview.project_plan_batch_scope !== null
}

export type PlanExecutionAction = 'approve' | 'execute' | 'retry'

export type TypedCoordinationRequestKind = Exclude<TaskCoordinationRequestKind, 'work_unit_plan'>

export const coordinationRequestKindLabels: Record<TaskCoordinationRequestKind, string> = {
  work_unit_plan: 'WorkUnit plan',
  review_findings: 'Review findings',
  validation_findings: 'Validation findings',
  external_feedback: 'External PR feedback',
  human_decision_resume: 'Human decision continuation',
}

export function isTypedCoordinationRequest(
  request: TaskCoordinationRequestResponse | null | undefined,
): request is TaskCoordinationRequestResponse & { kind: TypedCoordinationRequestKind } {
  return Boolean(request && request.kind !== 'work_unit_plan')
}

export function coordinationRequestKindLabel(
  request: TaskCoordinationRequestResponse | null | undefined,
): string {
  if (!request) return 'Coordination request'
  return coordinationRequestKindLabels[request.kind]
}

function typedRequestStateLabel(state: TaskCoordinationRequestResponse['state']): string {
  switch (state) {
    case 'requested':
      return 'Queued'
    case 'running':
      return 'Coordinator running'
    case 'triaged':
    case 'plan_ready':
    case 'awaiting_approval':
    case 'materialized':
      return 'Continuation recorded'
    case 'failed':
      return 'Continuation failed'
    case 'cancelled':
      return 'Continuation cancelled'
    case 'uncertain':
      return 'Outcome uncertain'
  }
}

export type TypedCoordinationProjection = {
  request: TaskCoordinationRequestResponse & { kind: TypedCoordinationRequestKind }
  kindLabel: string
  stateLabel: string
  queued: boolean
  running: boolean
  failed: boolean
  action: CoordinationNextAction
}

/**
 * Presentation projection for coordinator requests that are not WorkUnit-plan
 * preparation. These requests continue an exact existing flow (review,
 * validation, external feedback, or an answered Human decision); they never
 * prepare a replacement plan.
 */
export function deriveTypedCoordinationProjection(
  _overview: TaskCoordinationOverviewResponse,
  request: TaskCoordinationRequestResponse | null,
): TypedCoordinationProjection | null {
  if (!isTypedCoordinationRequest(request) || request.kind === 'review_findings') return null

  const kindLabel = coordinationRequestKindLabels[request.kind]
  const stateLabel = typedRequestStateLabel(request.state)
  const humanContinuation = request.kind === 'human_decision_resume'
  const preserved =
    'Existing plans, WorkUnits, and recorded evidence are preserved; this request does not prepare a new WorkUnit plan.'
  let action: CoordinationNextAction

  switch (request.state) {
    case 'requested':
      action = {
        summary: humanContinuation
          ? 'The Human decision continuation is queued.'
          : `${kindLabel} is queued.`,
        detail: humanContinuation
          ? `The answer is recorded, but no coordinator Agent Execution is recorded for this continuation yet. ${preserved}`
          : `The request is durable, but no coordinator Agent Execution is recorded yet. ${preserved}`,
        owner: 'Forge scheduler',
        kind: 'wait',
        tone: 'wait',
      }
      break
    case 'running':
      action = {
        summary: humanContinuation
          ? 'The coordinator is continuing from the Human decision.'
          : `The coordinator is processing ${kindLabel.toLowerCase()}.`,
        detail: humanContinuation
          ? `A coordinator Agent Execution is running for the recorded answer. It applies that answer to the existing flow; it is not a queued request and does not prepare a new WorkUnit plan. ${preserved}`
          : `A coordinator Agent Execution is running for this exact request. It continues the existing flow and does not prepare a new WorkUnit plan. ${preserved}`,
        owner: 'Coordinator Agent',
        kind: 'wait',
        tone: 'wait',
      }
      break
    case 'failed': {
      const failure = request.failure_message
        ? conciseBlockerText(request.failure_message)
        : `Forge recorded a failure for this ${kindLabel.toLowerCase()} continuation.`
      action = {
        summary: failure,
        detail: `The coordinator continuation failed. ${preserved} The exact recorded failure is available in the current request details.`,
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
      break
    }
    case 'uncertain':
      action = {
        summary: 'The coordinator continuation outcome is uncertain.',
        detail: `Forge will not repeat the external start automatically. Inspect the exact request before deciding whether another bounded turn is allowed. ${preserved}`,
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
      break
    case 'cancelled':
      action = {
        summary: `${kindLabel} continuation was cancelled.`,
        detail: `No new plan or correction is inferred from the cancelled request. ${preserved}`,
        owner: 'You',
        kind: 'manual',
        tone: 'info',
      }
      break
    case 'triaged':
    case 'plan_ready':
    case 'awaiting_approval':
    case 'materialized':
      action = {
        summary: humanContinuation
          ? 'The Human decision continuation is recorded.'
          : `${kindLabel} is recorded.`,
        detail: `The recorded disposition and its linked durable records govern the next step. The answer or request alone creates no correction, review pass, or new plan. ${preserved}`,
        owner: 'Forge',
        kind: 'wait',
        tone: 'info',
      }
      break
    default:
      action = {
        summary: 'The coordinator continuation has an unexpected state.',
        detail: `Recorded state: ${request.state}. Inspect the exact request before continuing. ${preserved}`,
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
  }

  return {
    request,
    kindLabel,
    stateLabel,
    queued: request.state === 'requested',
    running: request.state === 'running',
    failed: request.state === 'failed',
    action,
  }
}

export function hasOpenAgentWorkUnit(
  workUnits: WorkUnitResponse[],
  workUnitsState: ReviewFindingsDataState = 'loaded',
): boolean {
  return (
    workUnitsState === 'loaded' &&
    workUnits.some((unit) => unit.status === 'open' && unit.assigned_actor?.kind === 'agent')
  )
}

/**
 * The one explicit Human action that can turn the current exact plan into
 * WorkUnits and normal Task dispatch. A paused, cancelled, revoked, stale,
 * batch-owned, or terminal Task never exposes this action; the caller must
 * resume or repair authority first. A materialized plan only offers retry when
 * its receipt has at least one resolved open Agent-assigned WorkUnit. Completed,
 * Human-only, unassigned, cancelled, missing, loading, or errored unit data
 * never offers a no-op retry.
 */
export function derivePlanExecutionAction(
  overview: TaskCoordinationOverviewResponse,
  plan: TaskCoordinationPlanResponse | null,
  workUnits: WorkUnitResponse[] = [],
  workUnitsState: ReviewFindingsDataState = 'loaded',
): PlanExecutionAction | null {
  if (
    !plan ||
    overview.revoked_at ||
    overview.mode === 'manual' ||
    overview.project_plan_batch_scope !== null ||
    isTypedCoordinationRequest(overview.latest_request)
  ) {
    return null
  }
  if (
    overview.lifecycle.state === 'done' ||
    overview.lifecycle.state === 'merging' ||
    overview.lifecycle.state === 'ready_to_merge' ||
    overview.lifecycle.state === 'cancelled' ||
    overview.dispatch.state === 'cancelled' ||
    overview.dispatch.state === 'paused'
  ) {
    return null
  }
  if (overview.blockers.some((blocker) => blocker.code === 'coordination.authorization_stale')) {
    return null
  }
  if (plan.state === 'proposed') return plan.proposal_id ? 'approve' : null
  if (plan.state === 'approved') return plan.materialization ? null : 'execute'
  if (plan.state !== 'materialized' || !plan.materialization) return null
  if (plan.materialization.work_unit_ids.length === 0) return null
  if (overview.dispatch.state !== 'idle') return null
  if (workUnitsState !== 'loaded') return null

  const materializedIds = new Set(plan.materialization.work_unit_ids)
  const relevantUnits = workUnits.filter((unit) => materializedIds.has(unit.id))
  return hasOpenAgentWorkUnit(relevantUnits, workUnitsState) ? 'retry' : null
}

export function planExecutionActionLabel(action: PlanExecutionAction | null): string {
  switch (action) {
    case 'approve':
      return 'Approve and execute'
    case 'execute':
      return 'Execute approved plan'
    case 'retry':
      return 'Retry execution preparation'
    default:
      return 'Review plan'
  }
}

export function planExecutionGuideLabel(action: PlanExecutionAction | null): string {
  switch (action) {
    case 'approve':
      return 'Review plan to approve and execute'
    case 'execute':
      return 'Review approved plan to execute'
    case 'retry':
      return 'Review plan to retry execution'
    default:
      return 'Review plan'
  }
}

export function canEditTaskCoordinationAuthorization(
  overview: TaskCoordinationOverviewResponse,
): boolean {
  const batchScope = overview.project_plan_batch_scope
  return (
    overview.can_authorize &&
    (!batchScope || ['revoked', 'completed'].includes(batchScope.batch_state))
  )
}

export function isQualityBudgetExhausted(overview: TaskCoordinationOverviewResponse): boolean {
  return (
    overview.max_quality_requests > 0 &&
    overview.quality_request_count >= overview.max_quality_requests
  )
}

function hasCoordinatorProblem(overview: TaskCoordinationOverviewResponse): boolean {
  return overview.blockers.some((blocker) =>
    [
      'coordination.coordinator_missing',
      'coordination.coordinator_not_member',
      'coordination.coordinator_capability_missing',
    ].includes(blocker.code),
  )
}

export function isIntegrationRecoveryCode(code: string): boolean {
  return code.startsWith('integration.recovery.')
}

export function isTeamRecoveryCode(code: string): boolean {
  return isIntegrationRecoveryCode(code) || code.startsWith('review.report_repair.')
}

const recoveryPhaseLabels: Record<string, string> = {
  queued: 'Recovery queued',
  planning: 'Recovery planning',
  working: 'Reconciliation work allocated',
  integrating: 'Reconciliation complete; integration pending',
  reviewing: 'Reconciliation integrated; independent review pending',
  finalizing: 'Review passed; original integration being finalized',
}

export type CoordinationRecoveryBlocker = {
  code: string
  summary: string
  detail: string
  target: 'team' | 'work' | 'review' | 'decision' | 'retry'
  taskRoleId: string | null
  workUnitId: string | null
  checkpointId: string | null
  repositoryId?: string
  candidate?: string
  isRunning: boolean
  coveredResults?: string[]
  reviewStage?: 'running' | 'waiting' | 'findings' | 'reported'
}

/** Navigation and presentation only; existing domain operations retain authority. */
export function coordinationRecoveryBlockers(
  overview: TaskCoordinationOverviewResponse,
  units: WorkUnitResponse[] = [],
  checkpoints: ReviewCheckpointResponse[] = [],
  coverage: RepoReviewCoverageResponse[] = [],
): CoordinationRecoveryBlocker[] {
  const projected = overview.blockers.flatMap<CoordinationRecoveryBlocker>((blocker) => {
    const referencedId = blocker.work_unit_id ?? /^WorkUnit (\S+)/.exec(blocker.message)?.[1]
    const unit = units.find((item) => item.id === referencedId)
    const workerRunning = (unit?.readiness?.active_execution_ids.length ?? 0) > 0
    const repositories = coverage.filter((repo) =>
      blocker.repo_id
        ? repo.repo_id === blocker.repo_id
        : unit?.repository_ids?.includes(repo.repo_id),
    )
    const target = repositories.length === 1 ? repositories[0] : undefined
    const currentReview = checkpoints
      .filter(
        (checkpoint) =>
          target?.repo_id === checkpoint.repo_id &&
          ['queued', 'pending', 'in_review', 'blocked', 'reviewed'].includes(checkpoint.state) &&
          coverage.some(
            (repository) =>
              repository.repo_id === checkpoint.repo_id &&
              repository.candidate_commit === checkpoint.head_commit,
          ),
      )
      .sort((left, right) => right.created_at.localeCompare(left.created_at))[0]
    const reviewerRunning =
      currentReview && ['pending', 'in_review'].includes(currentReview.state)
        ? (currentReview.review_work_unit_ids ?? []).some((id) =>
            units.some(
              (review) =>
                review.id === id && (review.readiness?.active_execution_ids.length ?? 0) > 0,
            ),
          )
        : false
    const reviewStage = reviewerRunning
      ? ('running' as const)
      : currentReview?.state === 'reviewed'
        ? coverage.some(
            (repository) =>
              repository.repo_id === currentReview.repo_id && repository.status === 'findings_open',
          )
          ? ('findings' as const)
          : ('reported' as const)
        : ('waiting' as const)
    const common = {
      code: blocker.code,
      detail: blocker.message,
      taskRoleId: blocker.task_role_id,
      workUnitId: unit?.id ?? null,
      checkpointId: null,
      isRunning: workerRunning,
    }
    if (blocker.code.startsWith('review.report_repair.')) {
      return [
        {
          ...common,
          checkpointId: currentReview?.id ?? null,
          summary: blocker.code.endsWith('.queued')
            ? 'Invalid review report; waiting for coordinator recovery'
            : 'Report correction authorized; reviewer is queued',
          target: 'review' as const,
        },
      ]
    }
    if (blocker.code === 'coordination.failure_retry_exhausted') {
      return [{ ...common, summary: 'Failure retry budget is exhausted', target: 'retry' as const }]
    }
    if (blocker.code === 'coordination.human_continuation_failed') {
      return [
        {
          ...common,
          summary: 'Your answer is recorded; its continuation failed',
          target: 'decision' as const,
        },
      ]
    }
    if (blocker.code === 'review.checkpoint.reviewer_unavailable') {
      return [{ ...common, summary: 'Select one eligible reviewer', target: 'team' as const }]
    }
    if (blocker.code === 'review.checkpoint.limit_reached') {
      return [
        { ...common, summary: 'Review checkpoint budget is exhausted', target: 'review' as const },
      ]
    }
    if (
      ['integration.conflict', 'integration.failed', 'integration.rejected'].includes(
        blocker.code,
      ) ||
      isIntegrationRecoveryCode(blocker.code)
    ) {
      return [
        {
          ...common,
          isRunning:
            blocker.code === 'integration.recovery.reviewing' ? reviewerRunning : workerRunning,
          reviewStage: blocker.code === 'integration.recovery.reviewing' ? reviewStage : undefined,
          repositoryId: target?.repo_id,
          candidate: target?.candidate_commit ?? undefined,
          summary:
            blocker.code === 'integration.recovery.reviewing' && reviewStage === 'findings'
              ? `Independent review returned findings: ${unit?.title ?? 'recovered integration'}`
              : blocker.code === 'integration.recovery.reviewing' && reviewStage === 'reported'
                ? `Independent report recorded: ${unit?.title ?? 'recovered integration'}`
                : blocker.code === 'integration.recovery.reviewing' && reviewerRunning
                  ? `Independent review running: ${unit?.title ?? 'recovered integration'}`
                  : blocker.code === 'integration.recovery.working' && workerRunning
                    ? `Reconciliation running: ${unit?.title ?? 'completed work integration'}`
                    : isIntegrationRecoveryCode(blocker.code)
                      ? `${recoveryPhaseLabels[blocker.code.split('.').at(-1) ?? ''] ?? 'Recovery pending'}: ${unit?.title ?? 'completed work integration'}`
                      : unit
                        ? `Integration needs attention: ${unit.title}`
                        : 'Completed work needs integration attention',
          checkpointId:
            blocker.code === 'integration.recovery.reviewing' ? (currentReview?.id ?? null) : null,
          target:
            blocker.code === 'integration.recovery.reviewing'
              ? ('review' as const)
              : ('work' as const),
        },
      ]
    }
    return []
  })
  const blockedRepositories = coverage.filter((repository) => repository.status === 'blocked')
  for (const repository of blockedRepositories) {
    if (repository.reason_code && projected.some((item) => item.code === repository.reason_code))
      continue
    const checkpoint =
      checkpoints
        .filter((item) => item.repo_id === repository.repo_id && item.state === 'blocked')
        .sort((left, right) => right.created_at.localeCompare(left.created_at))
        .find((item) => item.head_commit === repository.candidate_commit) ??
      checkpoints
        .filter((item) => item.repo_id === repository.repo_id && item.state === 'blocked')
        .sort((left, right) => right.created_at.localeCompare(left.created_at))[0]
    const unavailable = repository.reason_code === 'review.checkpoint.reviewer_unavailable'
    projected.unshift({
      code: 'review.checkpoint.blocked',
      summary: unavailable
        ? 'Independent review is blocked by reviewer availability'
        : 'Independent range review is blocked',
      detail: unavailable
        ? 'The recorded checkpoint could not select an eligible independent reviewer. Inspect the blocked review and its retry control. A currently configured reviewer does not erase the earlier failed attempt.'
        : `Repository review is blocked: ${repository.reason_code ?? 'inspect the checkpoint evidence'}.`,
      target: 'review',
      taskRoleId: null,
      workUnitId: null,
      checkpointId: checkpoint?.id ?? null,
      isRunning: false,
    })
  }
  const grouped: CoordinationRecoveryBlocker[] = []
  for (const item of projected) {
    if (
      item.code !== 'integration.recovery.reviewing' ||
      (!item.checkpointId && !(item.repositoryId && item.candidate))
    ) {
      grouped.push(item)
      continue
    }
    const title = units.find((unit) => unit.id === item.workUnitId)?.title ?? 'Recovered result'
    const shared = grouped.find(
      (other) =>
        other.code === item.code &&
        other.checkpointId === item.checkpointId &&
        other.repositoryId === item.repositoryId &&
        other.candidate === item.candidate,
    )
    if (shared) {
      shared.coveredResults = [...(shared.coveredResults ?? []), title]
      shared.summary = !shared.checkpointId
        ? `${shared.coveredResults.length} recovered results await a review of ${shared.candidate?.slice(0, 8)}`
        : shared.reviewStage === 'findings'
          ? `One independent review returned findings for ${shared.coveredResults.length} recovered results`
          : shared.reviewStage === 'reported'
            ? `One independent report is recorded for ${shared.coveredResults.length} recovered results`
            : shared.isRunning
              ? `One independent review is running for ${shared.coveredResults.length} recovered results`
              : `One independent review is pending for ${shared.coveredResults.length} recovered results`
      shared.detail += `\n${item.detail}`
    } else grouped.push({ ...item, coveredResults: [title] })
  }
  return grouped
}

function firstCoordinationBlocker(
  overview: TaskCoordinationOverviewResponse,
  codes: string[],
): TaskCoordinationOverviewResponse['blockers'][number] | undefined {
  return overview.blockers.find((blocker) => codes.includes(blocker.code))
}

/**
 * Presentation-only projection of durable coordination facts. It deliberately
 * does not infer progress from Execution counts or from local UI state.
 */
export function deriveCoordinationNextAction(
  overview: TaskCoordinationOverviewResponse,
  request: TaskCoordinationRequestResponse | null,
  plan: TaskCoordinationPlanResponse | null,
  reviewContext: {
    automationIntents?: TaskReworkAutomationIntentResponse[]
    automationIntentsState?: ReviewFindingsDataState
    workUnits?: WorkUnitResponse[]
    workUnitsState?: ReviewFindingsDataState
    reviewFindings?: ReviewFindingResponse[]
    reviewFindingsState?: ReviewFindingsDataState
    humanDecisions?: HumanDecisionResponse[]
    humanDecisionsState?: ReviewFindingsDataState
    reviewCheckpoints?: ReviewCheckpointResponse[]
    reviewCoverage?: RepoReviewCoverageResponse[]
  } = {},
): CoordinationNextAction {
  if (overview.lifecycle.state === 'done') {
    return {
      summary: 'The Task is done.',
      detail:
        'No further coordination or delivery action is required. Results, review evidence, and Gate facts remain available.',
      owner: 'Nobody',
      kind: 'done',
      tone: 'done',
    }
  }

  if (overview.lifecycle.state === 'merging') {
    return {
      summary: 'Task integration is in progress.',
      detail:
        'Forge owns the serialized integration operation. Wait for its exact result; do not start another merge.',
      owner: 'Forge',
      kind: 'wait',
      tone: 'wait',
    }
  }

  if (overview.lifecycle.state === 'ready_to_merge') {
    return {
      summary: 'Task is ready for integration.',
      detail:
        'The current TaskLifecycle is ready_to_merge. Continue through the existing exact integration operation. Review triage does not change that state or admit integration.',
      owner: 'You',
      kind: 'wait',
      tone: 'action',
    }
  }

  if (overview.lifecycle.state === 'cancelled' || overview.dispatch.state === 'cancelled') {
    return {
      summary: 'This Task is cancelled.',
      detail:
        'No new preparation, materialization, or dispatch is admitted. Existing plans, WorkUnits, reviews, and evidence remain in history.',
      owner: 'Nobody',
      kind: 'done',
      tone: 'done',
    }
  }

  if (
    overview.blockers.some((blocker) => blocker.code === 'coordination.failure_retry_exhausted')
  ) {
    return {
      summary: 'The Task is blocked by its failure retry budget.',
      detail:
        'Open the failure retry budget and exact exhaustion recovery controls. Increasing coordinator turns does not authorize another failure-retry series.',
      owner: 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }
  const transport = overview.blockers.find(
    (blocker) => blocker.code === 'execution.transport_recovery',
  )
  if (
    transport &&
    overview.lifecycle.state === 'blocked' &&
    overview.dispatch.state === 'running'
  ) {
    return {
      summary: 'A worker lost its connection. Forge will retry the same session.',
      detail: transport.message,
      owner: 'Forge',
      kind: 'wait',
      tone: 'wait',
    }
  }
  if (
    overview.lifecycle.state === 'blocked' &&
    overview.lifecycle.reason_kind === 'executor_failed' &&
    overview.dispatch.state === 'running'
  ) {
    return {
      summary: 'A worker stopped. Recovery needs attention.',
      detail:
        'Inspect the failed attempt before continuing. This technical stop is separate from pending review decisions.',
      owner: 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }
  const reportRepair = overview.blockers.find((blocker) =>
    blocker.code.startsWith('review.report_repair.'),
  )
  if (reportRepair)
    return {
      summary: reportRepair.code.endsWith('.queued')
        ? 'Invalid review report; waiting for the orchestrator to request its correction.'
        : 'Review report correction is authorized; the reviewer is queued.',
      detail:
        'The exact review and its validation error are retained. The next reviewer attempt must regenerate the report under the same frozen contract.',
      owner: 'Forge',
      kind: 'wait',
      tone: 'wait',
    }
  const reviewFindings: ReviewFindingsProjection | null = deriveReviewFindingsProjection({
    overview,
    request,
    automationIntents: reviewContext.automationIntents,
    automationIntentsState: reviewContext.automationIntentsState,
    workUnits: reviewContext.workUnits,
    workUnitsState: reviewContext.workUnitsState,
    reviewFindings: reviewContext.reviewFindings,
    reviewFindingsState: reviewContext.reviewFindingsState,
    humanDecisions: reviewContext.humanDecisions,
    humanDecisionsState: reviewContext.humanDecisionsState,
  })
  if (
    reviewFindings &&
    !overview.blockers.some((blocker) => blocker.code === 'coordination.human_continuation_failed')
  )
    return reviewFindings.action

  if (overview.revoked_at) {
    return {
      summary: 'Coordination authorization is revoked.',
      detail:
        'Existing plans, WorkUnits, and running Executions are not deleted or stopped. Authorize coordination again to prepare more work, or continue through Advanced work.',
      owner: 'You',
      kind: 'authorize',
      tone: 'action',
    }
  }

  if (overview.mode === 'manual') {
    return {
      summary: 'Manual planning is active.',
      detail:
        'Create or edit roles and WorkUnits in Advanced work. Guided preparation is available after you authorize a coordinator and mode.',
      owner: 'You',
      kind: 'manual',
      tone: 'info',
    }
  }

  if (overview.blockers.some((blocker) => blocker.code === 'coordination.authorization_stale')) {
    return {
      summary: 'The saved Task team changed.',
      detail:
        'Forge will not use a stale team snapshot. Review the current roles and members, then save the authorization again.',
      owner: 'You',
      kind: 'authorize',
      tone: 'blocked',
    }
  }

  if (hasCoordinatorProblem(overview)) {
    return {
      summary: 'The Task coordinator needs attention.',
      detail:
        'Review the current Task team, choose an active Agent in a role with orchestration capability, and save the authorization again.',
      owner: 'You',
      kind: 'authorize',
      tone: 'blocked',
    }
  }

  const recoveryBlockers = coordinationRecoveryBlockers(
    overview,
    reviewContext.workUnits,
    reviewContext.reviewCheckpoints,
    reviewContext.reviewCoverage,
  )
  const blockedReview = recoveryBlockers.find((item) => item.code === 'review.checkpoint.blocked')
  if (blockedReview) {
    return {
      summary: blockedReview.summary,
      detail: blockedReview.detail,
      owner: recoveryBlockers.some((item) => item.isRunning) ? 'Team and You' : 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }
  if (recoveryBlockers.some((item) => item.target === 'decision')) {
    return {
      summary: 'Your answer is recorded, but its continuation failed.',
      detail:
        'Open the saved answer recovery below. Other work can run concurrently; it does not mean your correction request was applied.',
      owner: recoveryBlockers.some((item) => item.isRunning) ? 'Team and You' : 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }
  if (request?.kind === 'human_decision_resume' && request.state === 'failed') {
    const failed = deriveTypedCoordinationProjection(overview, request)
    if (failed) return failed.action
  }
  const orchestratedRecovery = overview.blockers.filter((blocker) =>
    isIntegrationRecoveryCode(blocker.code),
  )
  const humanRecovery = overview.blockers.some((blocker) =>
    [
      'review.checkpoint.reviewer_unavailable',
      'review.checkpoint.limit_reached',
      'integration.conflict',
      'integration.failed',
      'integration.rejected',
    ].includes(blocker.code),
  )
  if (orchestratedRecovery.length && !humanRecovery && overview.dispatch.state === 'running') {
    if (reviewContext.workUnitsState === 'loading' || reviewContext.workUnitsState === 'error') {
      return {
        summary:
          reviewContext.workUnitsState === 'loading'
            ? 'Loading team activity…'
            : 'Team activity could not be loaded.',
        detail: 'Recovery is recorded. Open work details to verify current activity.',
        owner: 'Forge',
        kind: 'wait',
        tone: 'wait',
      }
    }
    return {
      summary: recoveryBlockers.some((item) => item.reviewStage === 'findings')
        ? 'Independent review returned findings for recovered work.'
        : recoveryBlockers.some((item) => item.reviewStage === 'reported')
          ? 'Independent reports are recorded; recovery finalization is pending.'
          : orchestratedRecovery.some((item) => item.code === 'integration.recovery.reviewing')
            ? recoveryBlockers.some(
                (item) => item.code === 'integration.recovery.reviewing' && item.isRunning,
              )
              ? 'Independent review is running for recovered work.'
              : 'Recovery work is integrated; waiting for independent review.'
            : orchestratedRecovery.some((item) => item.code === 'integration.recovery.working')
              ? recoveryBlockers.some(
                  (item) => item.code === 'integration.recovery.working' && item.isRunning,
                )
                ? 'An Agent is reconciling integration conflicts.'
                : 'Reconciliation work is waiting to start.'
              : 'Integration recovery is pending.',
      detail:
        'The recovery stages below show the recorded plan, reconciliation, integration and review waits. Active Execution counts indicate whether an Agent is running; queued work is not active work.',
      owner: 'Forge',
      kind: 'wait',
      tone: 'wait',
    }
  }
  const typedRequest = deriveTypedCoordinationProjection(overview, request)
  const recordedContinuation =
    typedRequest &&
    request &&
    ['triaged', 'plan_ready', 'awaiting_approval', 'materialized'].includes(request.state)
  if (recordedContinuation) {
    const recovery = recoveryBlockers
    if (recovery.length) {
      const active =
        reviewContext.workUnitsState === 'loaded' &&
        (reviewContext.workUnits ?? []).some(
          (unit) => unit.status === 'open' && unit.readiness.active_execution_ids.length > 0,
        )
      return {
        summary: active
          ? 'Work is running with blockers that need your attention.'
          : 'The Task is blocked and needs your attention.',
        detail: `${recovery.map((blocker) => blocker.summary).join('. ')}. The recorded continuation remains in history. Open the recovery controls below to continue.`,
        owner: active ? 'Team and You' : 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
    }
    if (overview.dispatch.state === 'paused')
      return {
        summary: 'The Task is paused.',
        detail: 'The continuation is recorded. Resume dispatch before new work can start.',
        owner: 'You',
        kind: 'resume',
        tone: 'action',
      }
    if (overview.lifecycle.state === 'blocked')
      return {
        summary: 'The Task lifecycle is blocked.',
        detail:
          'Resolve the recorded lifecycle blocker before expecting the continuation to progress.',
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
  }
  if (request?.kind === 'human_decision_resume' && request.state === 'triaged') {
    const runningUnits =
      reviewContext.workUnitsState === 'loaded'
        ? (reviewContext.workUnits ?? []).filter(
            (unit) =>
              unit.status === 'open' && (unit.readiness?.active_execution_ids.length ?? 0) > 0,
          )
        : []
    if (runningUnits.length) {
      return {
        summary: 'The team is working.',
        detail: `${runningUnits.length} work ${runningUnits.length === 1 ? 'item is' : 'items are'} running. Forge continues the existing work automatically.`,
        owner: 'Team',
        kind: 'wait',
        tone: 'wait',
      }
    }
  }
  if (
    recordedContinuation &&
    reviewContext.workUnitsState === 'loaded' &&
    !(reviewContext.workUnits ?? []).some(
      (unit) => unit.status === 'open' && unit.readiness.active_execution_ids.length > 0,
    )
  ) {
    const integration = overview.blockers.find((blocker) =>
      ['integration.running', 'integration.pending'].includes(blocker.code),
    )
    const review = overview.blockers.find((blocker) => blocker.code === 'review.checkpoint.pending')
    if (integration || review)
      return {
        summary: integration
          ? integration.code === 'integration.running'
            ? 'Integration is in progress.'
            : 'Completed work is waiting for integration.'
          : 'Waiting for the prerequisite checkpoint review.',
        detail: (integration ?? review)!.message,
        owner: integration ? 'Forge integration' : 'Forge review',
        kind: 'wait',
        tone: 'wait',
      }
    return {
      summary: 'No Agent work is running.',
      detail:
        'The continuation is recorded. Current work, review and delivery records determine what can happen next.',
      owner: 'Forge',
      kind: 'wait',
      tone: 'info',
    }
  }
  if (typedRequest) return typedRequest.action

  if (isTurnBudgetExhausted(overview)) {
    const batchScope = overview.project_plan_batch_scope
    if (batchScope?.blocker === 'coordination:coordination.budget_exhausted') {
      if (batchScope.batch_state === 'running') {
        return {
          summary: 'The Project batch is waiting for a preparation turn.',
          detail:
            'A Project owner or admin can increase max_turns in Autonomy limits below. The scheduler retries this Task on its next tick only while the same batch is running and its exact authorization, team, and prerequisite checks pass.',
          owner: 'You',
          kind: 'blocked',
          tone: 'blocked',
        }
      }
      if (batchScope.batch_state === 'paused') {
        return {
          summary: 'The Project batch is paused.',
          detail:
            'Increasing max_turns will not restart a paused batch. Resume this exact batch before the scheduler can retry the Task.',
          owner: 'You',
          kind: 'blocked',
          tone: 'blocked',
        }
      }
      return {
        summary: `The Project batch is ${batchScope.batch_state}.`,
        detail:
          'Increasing max_turns does not restart a revoked or completed batch. Its recorded Task and coordination history remains available.',
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
    }
    return {
      summary: 'The preparation-turn limit is exhausted.',
      detail: `Forge recorded ${overview.turn_count} of ${overview.max_turns} preparation turns. It will not accept another automatic turn. Continue with existing work or through Advanced work; a new budget requires an explicit product decision.`,
      owner: 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }

  if (request?.state === 'requested' || request?.state === 'running') {
    return {
      summary: 'The coordinator Agent is preparing a plan.',
      detail:
        overview.dispatch.state === 'paused'
          ? 'The read-only turn may finish, but materialization and task launch remain paused until you resume.'
          : 'Forge admitted one bounded read-only turn. No WorkUnit or worker is created until a plan is materialized.',
      owner: 'Coordinator Agent',
      kind: 'wait',
      tone: 'wait',
    }
  }

  if (request?.state === 'uncertain') {
    if (overview.project_plan_batch_scope) {
      return {
        summary: 'The Project batch has an uncertain coordination result.',
        detail:
          'Inspect the exact Task request and Project batch blocker. This batch-scoped Task cannot use the generic request route; do not start a duplicate turn.',
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
    }
    return {
      summary: 'The provider outcome is uncertain.',
      detail:
        'Forge will not repeat the external start automatically. Inspect the recorded request and host state, then decide whether to request a new bounded turn.',
      owner: 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }

  if (request?.state === 'failed') {
    if (overview.project_plan_batch_scope) {
      return {
        summary: 'The Project batch coordination turn failed.',
        detail:
          'Inspect the exact recorded failure and Project batch blocker. This Task cannot use the generic coordination request route.',
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
    }
    return {
      summary: 'Plan preparation failed.',
      detail: request.failure_message
        ? `The recorded failure is: ${request.failure_message}`
        : 'Inspect the recorded failure, fix the concrete blocker, and request another turn if authority and budget still allow it.',
      owner: 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }

  const batchScope = overview.project_plan_batch_scope
  if (batchScope) {
    if (batchScope.blocker === 'coordination:coordination.budget_exhausted') {
      if (batchScope.batch_state === 'running') {
        return {
          summary: 'The Project batch will retry this Task.',
          detail:
            'Preparation-turn budget is available again. The scheduler retries on its next tick after rechecking the same batch authorization, Task team, and prerequisites.',
          owner: 'Project scheduler',
          kind: 'wait',
          tone: 'wait',
        }
      }
      if (batchScope.batch_state === 'paused') {
        return {
          summary: 'The Project batch is paused.',
          detail:
            'Increasing max_turns does not resume the batch. Resume this exact batch before the scheduler can retry the Task.',
          owner: 'You',
          kind: 'blocked',
          tone: 'blocked',
        }
      }
      return {
        summary: `The Project batch is ${batchScope.batch_state}.`,
        detail:
          'Increasing max_turns does not restart a revoked or completed batch. Its recorded Task and coordination history remains available.',
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
    }
    if (batchScope.batch_state === 'paused') {
      return {
        summary: 'The Project batch is paused.',
        detail:
          'No Task is admitted while this batch is paused. Resolve the recorded blocker and resume this exact batch when it is ready.',
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
    }
    if (batchScope.batch_state === 'revoked' || batchScope.batch_state === 'completed') {
      return {
        summary: `The Project batch is ${batchScope.batch_state}.`,
        detail:
          'The scheduler will not admit more Tasks from a revoked or completed batch. Its recorded Task and coordination history remains available.',
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
    }
    return {
      summary: 'The Project batch controls the next coordination step.',
      detail:
        'This Task does not accept a generic coordination turn or generic plan execution while its authorization is scoped to a Project batch. Use the Project batch controls to continue.',
      owner: 'Project scheduler',
      kind: 'wait',
      tone: 'wait',
    }
  }

  if (plan?.state === 'proposed') {
    if (overview.dispatch.state === 'paused') {
      return {
        summary: 'The plan is ready, but the Task is paused.',
        detail:
          'Resume the Task before approving and executing this exact plan. Approval executes through the normal Task dispatcher; Human-assigned work stays pending for its person.',
        owner: 'You',
        kind: 'resume',
        tone: 'action',
      }
    }
    if (!plan.proposal_id) {
      return {
        summary: 'This plan requires its exact Human decision.',
        detail:
          'Inspect the coordinator replan records and use the linked Human decision; generic plan approval cannot replace it.',
        owner: 'You',
        kind: 'blocked',
        tone: 'action',
      }
    }
    return {
      summary: 'A plan is ready for your review.',
      detail:
        'Inspect the exact plan digest and proposed WorkUnits, then approve and execute or reject. Approval executes through the normal Task dispatcher; Human-assigned work stays pending for its person.',
      owner: 'You',
      kind: 'approve',
      tone: 'action',
    }
  }

  if (plan?.state === 'approved' && !plan.materialization) {
    if (overview.dispatch.state === 'paused') {
      return {
        summary: 'The plan is approved while the Task is paused.',
        detail:
          'Resume the Task before executing the exact approved plan. Forge then creates its WorkUnits and requests normal Task dispatch in one operation.',
        owner: 'You',
        kind: 'resume',
        tone: 'action',
      }
    }
    return {
      summary: 'The approved plan is ready to execute.',
      detail:
        'Execute the exact approved plan to create its WorkUnits, dependencies, review subject, and Artifact inputs, then request normal Task dispatch. Human-assigned work stays pending for its person.',
      owner: 'You',
      kind: 'materialize',
      tone: 'action',
    }
  }

  const integrationBlocker = firstCoordinationBlocker(overview, [
    'integration.conflict',
    'integration.failed',
    'integration.rejected',
    'integration.running',
    'integration.pending',
  ])
  const reviewCheckpoint = firstCoordinationBlocker(overview, ['review.checkpoint.pending'])
  const integrationWait = integrationBlocker
    ? ['integration.running', 'integration.pending'].includes(integrationBlocker.code)
    : false
  const integrationHardFailure = Boolean(integrationBlocker && !integrationWait)
  const deferredByTaskState =
    !integrationHardFailure && (integrationWait || Boolean(reviewCheckpoint))
  const deferredDetail = [integrationBlocker?.message, reviewCheckpoint?.message]
    .filter((value): value is string => Boolean(value))
    .join(' ')
  if (deferredByTaskState && overview.lifecycle.state === 'blocked') {
    const reason = overview.lifecycle.reason_kind
      ? ` Recorded reason: ${overview.lifecycle.reason_kind.replaceAll('_', ' ')}${overview.lifecycle.reason_ref ? ` (${overview.lifecycle.reason_ref})` : ''}.`
      : ''
    return {
      summary: 'The Task lifecycle is blocked before integration or review can continue.',
      detail: `Automatic integration and checkpoint review do not run while the Task lifecycle is blocked.${reason} Resolve the lifecycle block before expecting the pending work to progress.${deferredDetail ? ` ${deferredDetail}` : ''}`,
      owner: 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }
  if (deferredByTaskState && overview.dispatch.state === 'paused') {
    return {
      summary: 'Integration and checkpoint review are paused with Task dispatch.',
      detail: `Automatic integration runs only while Task dispatch is running and the lifecycle is not blocked. Resume this Task before Forge can continue the pending integration or checkpoint review.${deferredDetail ? ` ${deferredDetail}` : ''}`,
      owner: 'You',
      kind: 'resume',
      tone: 'action',
    }
  }
  if (integrationBlocker) {
    const activeExecutionCount =
      reviewContext.workUnitsState === 'loaded'
        ? (reviewContext.workUnits ?? []).filter(
            (unit) =>
              unit.status === 'open' && (unit.readiness?.active_execution_ids.length ?? 0) > 0,
          ).length
        : null
    if (
      ['integration.conflict', 'integration.failed', 'integration.rejected'].includes(
        integrationBlocker.code,
      )
    ) {
      return {
        summary: 'Task integration needs attention.',
        detail:
          activeExecutionCount && activeExecutionCount > 0
            ? `${integrationBlocker.message} ${activeExecutionCount} other WorkUnit${activeExecutionCount === 1 ? '' : 's'} currently record an active Execution.`
            : integrationBlocker.message,
        owner: 'You',
        kind: 'blocked',
        tone: 'blocked',
      }
    }
    if (activeExecutionCount && activeExecutionCount > 0) {
      return {
        summary:
          integrationBlocker.code === 'integration.running'
            ? 'Agent work is running while integration is in progress.'
            : 'Agent work is running while completed work waits for integration.',
        detail: `${integrationBlocker.message} ${activeExecutionCount} WorkUnit${activeExecutionCount === 1 ? '' : 's'} currently record an active Execution.`,
        owner: 'Forge',
        kind: 'wait',
        tone: 'info',
      }
    }
    return {
      summary:
        integrationBlocker.code === 'integration.running'
          ? 'Integration is in progress.'
          : 'Completed work is waiting for integration.',
      detail:
        activeExecutionCount === 0
          ? `${integrationBlocker.message} No open WorkUnit currently records an active Execution.`
          : integrationBlocker.message,
      owner: 'Forge integration',
      kind: 'wait',
      tone: 'wait',
    }
  }

  if (reviewCheckpoint) {
    return {
      summary: 'Waiting for the prerequisite checkpoint review.',
      detail: reviewCheckpoint.message,
      owner: 'Forge review',
      kind: 'wait',
      tone: 'wait',
    }
  }

  const orchestratorFailure = firstCoordinationBlocker(overview, [
    'coordination.orchestrator_failure',
  ])
  if (orchestratorFailure) {
    return {
      summary: 'The last coordinator turn failed.',
      detail: `${orchestratorFailure.message} Later durable progress clears this status; request another bounded turn after correcting the cause if budget and authority allow.`,
      owner: 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }

  if (plan?.materialization) {
    if (overview.dispatch.state === 'paused') {
      return {
        summary: 'Work is prepared, but new dispatch is paused.',
        detail:
          'Work already running may continue. Resume before retrying execution preparation or admitting eligible WorkUnits.',
        owner: 'You',
        kind: 'resume',
        tone: 'action',
      }
    }
    const executionAction = derivePlanExecutionAction(
      overview,
      plan,
      reviewContext.workUnits ?? [],
      reviewContext.workUnitsState,
    )
    if (executionAction === 'retry') {
      return {
        summary: 'Work preparation did not start the dispatcher.',
        detail:
          'Retry execution preparation with this exact materialized plan. Forge reuses its WorkUnits and receipt, then requests normal Task dispatch; Human-assigned work stays pending for its person.',
        owner: 'You',
        kind: 'materialize',
        tone: 'action',
      }
    }
    if (plan.materialization.work_unit_ids.length === 0) {
      return {
        summary: 'The materialized plan has no WorkUnit.',
        detail:
          'No dispatcher work can start from this plan. Prepare a new plan or create work in Advanced work.',
        owner: 'You',
        kind: overview.can_request ? 'request' : 'blocked',
        tone: overview.can_request ? 'action' : 'blocked',
      }
    }
    if (reviewContext.workUnitsState === 'loaded') {
      const materializedIds = new Set(plan.materialization.work_unit_ids)
      const relevantUnits = (reviewContext.workUnits ?? []).filter((unit) =>
        materializedIds.has(unit.id),
      )
      const currentUnits = relevantUnits.filter((unit) => unit.status !== 'cancelled')
      if (relevantUnits.length && !currentUnits.length) {
        return {
          summary: 'The materialized plan has no current WorkUnit.',
          detail:
            'Its WorkUnits are cancelled and remain in history. Prepare a new plan or create work in Advanced work; retrying execution would not create work.',
          owner: 'You',
          kind: overview.can_request ? 'request' : 'blocked',
          tone: overview.can_request ? 'action' : 'blocked',
        }
      }
      const openUnits = currentUnits.filter((unit) => unit.status === 'open')
      if (openUnits.length && openUnits.every((unit) => unit.assigned_actor?.kind === 'human')) {
        return {
          summary: 'Human work is waiting for its assigned person.',
          detail:
            'The plan is materialized and no open Agent work is waiting for dispatch. Human-assigned WorkUnits remain pending until that person submits their result.',
          owner: 'Assigned Human',
          kind: 'wait',
          tone: 'info',
        }
      }
    }
    return {
      summary: 'Work is prepared; the normal dispatcher decides what can start.',
      detail: `${plan.materialization.work_unit_ids.length} WorkUnit${plan.materialization.work_unit_ids.length === 1 ? '' : 's'} exist from the exact plan. ${dispatchStateLabel(overview.dispatch.state)}. Human-assigned work stays pending for its person.`,
      owner: 'Forge dispatcher',
      kind: 'wait',
      tone: 'info',
    }
  }

  if (plan?.state === 'rejected' || plan?.state === 'superseded') {
    return {
      summary:
        plan.state === 'rejected'
          ? 'The proposed plan was rejected.'
          : 'A newer plan superseded this one.',
      detail:
        'The recorded proposal remains in history. Request a new bounded turn with an updated objective, or continue through Advanced work.',
      owner: 'You',
      kind: 'request',
      tone: 'action',
    }
  }

  if (overview.can_request) {
    return {
      summary: 'Describe the outcome and prepare a plan.',
      detail:
        'The saved Task team prepares the breakdown, including its proposed WorkUnits. The request itself creates no WorkUnit and starts no worker; you approve and execute the exact plan afterwards.',
      owner: 'You',
      kind: 'request',
      tone: 'action',
    }
  }

  if (overview.blockers.length) {
    return {
      summary: 'Coordination is blocked.',
      detail: readableCoordinationCode(overview.blockers[0].code),
      owner: 'You',
      kind: 'blocked',
      tone: 'blocked',
    }
  }

  return {
    summary: 'Coordination is awaiting the next durable fact.',
    detail:
      'Refresh the Task state. The UI does not infer progress from local state or from the number of Executions.',
    owner: 'Forge',
    kind: 'wait',
    tone: 'info',
  }
}
