import { prerequisiteIssues } from './acceptance-checks'
import { captureLabel } from './capture-readiness'
import { ReviewPrerequisites } from './review-prerequisites-panel'
import { priorEntry, reviewPrerequisites } from './review-prerequisites'
import { needsRecoveryChoice, stalledTarget } from './interrupted-work'
import { StalledWorkerRecovery } from './stalled-worker-recovery'
import { TaskProgress } from './task-progress'
import { useProgressText } from '@/components/work-progress'
import { CoordinatorAvailabilityRecoveryPanel } from './coordinator-availability-recovery-panel'
import { isCorrectionBudgetFailure, openTaskControl } from './saved-triage-recovery-panel'
import { currentWorkerModel } from './worker-activity'
import { RepositoryIdentity } from '@/components/repository-identity'
import { ReviewPriorities } from './review-priorities'
import { useOperabilityText } from '@/lib/operability-copy'
import { humanDecisionSummary, isPriorRangeQuestion } from './human-decision-summary'
import { Link } from '@tanstack/react-router'
import {
  useTaskHumanDecisionsQuery,
  useTaskInterventionsQuery,
  useTaskQualityRequestsQuery,
  type useTaskReviewFindingsQuery,
  useTaskReworkAutomationQuery,
} from '@/api/hooks'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { resolveActorIdentity } from '@/features/task-roles/ActorIdentity'
import type {
  AgentResponse,
  ExecutionResponse,
  DaemonResponse,
  GateResponse,
  ProjectMemberResponse,
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  ReviewContextResponse,
  ReviewLineResponse,
  Task,
  TaskCoordinationOverviewResponse,
  TaskLaunchPreflightResponse,
  WorkUnitResponse,
} from '@/types/generated'
import {
  deriveJourney,
  type JourneyProjection,
  type JourneyStage,
  type JourneyStageStatus,
} from './task-journey'
import {
  conciseBlockerText,
  coordinationRequestKindLabel,
  deriveTypedCoordinationProjection,
  coordinationRecoveryBlockers,
  isIntegrationRecoveryCode,
  isTeamRecoveryCode,
} from './task-coordination-status'
import { deriveReviewFindingsProjection, type ReviewFindingsDataState } from './task-review-triage'

const statusLabels: Record<JourneyStageStatus, string> = {
  done: 'Complete',
  current: 'Needs action',
  waiting: 'Waiting',
  blocked: 'Blocked',
  not_started: 'Not started',
}

const statusClasses: Record<JourneyStageStatus, string> = {
  done: 'border-emerald-700/30 bg-emerald-50 text-emerald-950 dark:border-emerald-400/30 dark:bg-emerald-950/20 dark:text-emerald-100',
  current: 'border-primary/40 bg-primary/5',
  waiting: 'border-border-subtle bg-muted/20',
  blocked:
    'border-amber-400/60 bg-amber-50 text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100',
  not_started: 'border-border-subtle bg-card',
}

const disclosureClass =
  'rounded-md border border-border-subtle bg-background/50 p-3 text-sm [&>summary]:cursor-pointer [&>summary]:font-semibold [&>summary]:focus-visible:outline-none [&>summary]:focus-visible:ring-2 [&>summary]:focus-visible:ring-ring'

const workStageLabels: Partial<Record<JourneyStage['id'], string>> = {
  execution: 'Execution',
  quality: 'Review',
  delivery: 'Delivery',
}

function StageCard({ stage, index }: { stage: JourneyStage; index: number }) {
  return (
    <li
      className={`min-w-0 rounded-md border p-3 ${statusClasses[stage.status]}`}
      aria-label={`${stage.title}: ${statusLabels[stage.status]}`}
    >
      <div className="flex flex-wrap items-center gap-2">
        <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full border border-current text-xs font-semibold">
          {index + 1}
        </span>
        <h3 className="min-w-0 break-words text-sm font-semibold">{stage.title}</h3>
        <Badge variant={stage.status === 'blocked' ? 'destructive' : 'outline'} className="ml-auto">
          {statusLabels[stage.status]}
        </Badge>
      </div>
      <p className="mt-2 break-words text-sm font-medium">{stage.summary}</p>
      <p className="mt-1 break-words text-xs opacity-80">{stage.detail}</p>
    </li>
  )
}

type ReferenceRow = [label: string, value: string | null | undefined]

function ReferenceList({ rows }: { rows: ReferenceRow[] }) {
  const visibleRows = rows.filter((row): row is [string, string] => Boolean(row[1]))
  if (!visibleRows.length) return null
  return (
    <dl className="mt-2 space-y-1 text-xs text-muted-foreground">
      {visibleRows.map(([label, value], index) => (
        <div
          key={`${label}:${index}`}
          className="grid gap-0.5 sm:grid-cols-[minmax(0,10rem)_minmax(0,1fr)]"
        >
          <dt className="font-medium">{label}</dt>
          <dd className="break-all">{value}</dd>
        </div>
      ))}
    </dl>
  )
}

function dataStateLabel(state: ReviewFindingsDataState) {
  if (state === 'loaded') return 'available'
  if (state === 'loading') return 'loading'
  return 'unavailable'
}

function blockerGroupKey(summary: string) {
  return summary
    .trim()
    .toLowerCase()
    .replace(/\s+/g, ' ')
    .replace(/[.!?]+$/, '')
}

type BlockerGroup = {
  key: string
  primary: string
  originals: JourneyProjection['blockerDetails']
}

function groupBlockers(blockers: JourneyProjection['blockerDetails']): BlockerGroup[] {
  const groups = new Map<string, BlockerGroup>()
  for (const blocker of blockers) {
    const key = blockerGroupKey(blocker.summary)
    const primary = conciseBlockerText(blocker.summary) || 'Recorded blocker'
    const existing = groups.get(key)
    if (existing) {
      existing.originals.push(blocker)
    } else {
      groups.set(key, { key, primary, originals: [blocker] })
    }
  }
  return [...groups.values()]
}

export function TaskJourneyPanel({
  task,
  executions = [],
  canManageReviewInputs = false,
  reviewContext,
  reviewContextError,
  reviewFindingsQuery,
  onOpenFinding,
  coordination,
  dispatch,
  workUnits,
  workUnitsState,
  onRetryWorkUnits,
  reviewLines,
  reviewCheckpoints,
  reviewCheckpointsState,
  reviewCoverage,
  reviewCoverageState,
  gates,
  agents,
  members,
  daemons,
  onOpenAdvancedWork,
  onOpenWorkUnit,
  onOpenTaskRole,
  onOpenReview,
  onOpenResults,
}: {
  task: Task
  executions?: ExecutionResponse[]
  canManageReviewInputs?: boolean
  reviewContext?: ReviewContextResponse
  reviewContextError?: boolean
  reviewFindingsQuery: Pick<
    ReturnType<typeof useTaskReviewFindingsQuery>,
    'data' | 'isError' | 'isFetching' | 'refetch'
  >
  onOpenFinding?: (id: string) => void
  coordination: TaskCoordinationOverviewResponse
  dispatch: TaskLaunchPreflightResponse | undefined
  workUnits: WorkUnitResponse[]
  workUnitsState: ReviewFindingsDataState
  onRetryWorkUnits: () => void
  reviewLines: ReviewLineResponse[]
  reviewCheckpoints: ReviewCheckpointResponse[]
  reviewCheckpointsState: ReviewFindingsDataState
  reviewCoverage: RepoReviewCoverageResponse[]
  reviewCoverageState: ReviewFindingsDataState
  gates: GateResponse[]
  agents: AgentResponse[]
  members: ProjectMemberResponse[]
  daemons: DaemonResponse[]
  onOpenAdvancedWork: () => void
  onOpenWorkUnit?: (id: string) => void
  onOpenTaskRole?: (id: string | null) => void
  onOpenReview: (checkpointId?: string | null, target?: string) => void
  onOpenResults: () => void
}) {
  const text = useOperabilityText()
  const progress = useProgressText()
  const qualityQuery = useTaskQualityRequestsQuery(task.id)
  const interventionsQuery = useTaskInterventionsQuery(task.id)
  const reworkAutomationQuery = useTaskReworkAutomationQuery(task.id)
  const humanDecisionsQuery = useTaskHumanDecisionsQuery(task.id)
  const automationIntents = reworkAutomationQuery.data?.items ?? []
  const automationIntentsState: ReviewFindingsDataState = reworkAutomationQuery.isError
    ? 'error'
    : reworkAutomationQuery.data === undefined
      ? 'loading'
      : 'loaded'
  const reviewFindingsState: ReviewFindingsDataState = reviewFindingsQuery.isError
    ? 'error'
    : reviewFindingsQuery.data === undefined
      ? 'loading'
      : 'loaded'
  const humanDecisionsState: ReviewFindingsDataState = humanDecisionsQuery.isError
    ? 'error'
    : humanDecisionsQuery.data === undefined
      ? 'loading'
      : 'loaded'
  const reviewFindingItems = reviewFindingsQuery.data?.items ?? []
  const humanDecisions = (humanDecisionsQuery.data?.items ?? []).filter(
    (item) => !isPriorRangeQuestion(item, coordination.authorization_version),
  )
  const reviewFindings = deriveReviewFindingsProjection({
    overview: coordination,
    request: coordination.latest_request,
    automationIntents,
    automationIntentsState,
    workUnits,
    workUnitsState,
    reviewFindings: reviewFindingItems,
    reviewFindingsState,
    humanDecisions,
    humanDecisionsState,
  })
  const journey = deriveJourney({
    task,
    coordination,
    dispatch: dispatch?.dispatch,
    workUnits,
    reviewLines,
    reviewCheckpoints,
    reviewCheckpointsState,
    reviewCoverage,
    reviewCoverageState,
    gates,
    qualityRequests: qualityQuery.data?.items ?? [],
    interventions: interventionsQuery.data?.items ?? [],
    reviewAutomationIntents: automationIntents,
    reviewAutomationIntentsState: automationIntentsState,
    workUnitsState,
    reviewFindings: reviewFindingItems,
    reviewFindingsState,
    humanDecisions,
    humanDecisionsState,
  })
  const pendingCaptures = humanDecisions.filter(
    (decision) =>
      decision.state === 'answered' &&
      decision.capture_finding_id &&
      decision.development_capture_scope &&
      !['closed', 'fixed'].includes(decision.capture_status ?? '') &&
      !['done', 'cancelled', 'merging'].includes(task.lifecycle.state),
  )
  function renderCapture(decision: (typeof pendingCaptures)[number], inline: boolean) {
    const unit = workUnits.find((item) => item.id === decision.capture_work_unit_id)
    return (
      <section
        key={decision.id}
        className="min-w-0 space-y-2 rounded-md border border-amber-400/50 bg-amber-50/40 p-3 text-sm dark:bg-amber-950/10"
        data-testid="capture-status"
      >
        <div className="flex flex-wrap items-center gap-2">
          <h3 className="font-semibold">{progress('captureAwaitingProof')}</h3>
          {unit?.status === 'completed' ? (
            <Badge variant="outline">{progress('captureWorkComplete')}</Badge>
          ) : null}
        </div>
        {!inline ? <p className="break-words">{decision.capture_title ?? unit?.title}</p> : null}
        <p>{progress(captureLabel(decision.capture_status))}</p>
        <div className="flex flex-wrap gap-x-4 gap-y-2">
          {!inline && onOpenFinding && decision.capture_finding_id ? (
            <button
              type="button"
              className="underline"
              onClick={() => onOpenFinding(decision.capture_finding_id!)}
            >
              {progress('captureViewFinding')}
            </button>
          ) : null}
          {unit && onOpenWorkUnit ? (
            <button type="button" className="underline" onClick={() => onOpenWorkUnit(unit.id)}>
              {progress('captureViewWork')}
            </button>
          ) : null}
          <button type="button" className="underline" onClick={onOpenResults}>
            {progress('captureViewEvidence')}
          </button>
        </div>
      </section>
    )
  }
  const currentRequest = coordination.latest_request
  const requestKindLabel = coordinationRequestKindLabel(currentRequest)
  const typedRequest = deriveTypedCoordinationProjection(coordination, currentRequest)
  const requestStateLabel =
    reviewFindings?.stateLabel ??
    typedRequest?.stateLabel ??
    currentRequest?.state.replaceAll('_', ' ')
  const blockerGroups = groupBlockers(journey.blockerDetails)
  const recoveryBlockers = coordinationRecoveryBlockers(
    coordination,
    workUnits,
    reviewCheckpoints,
    reviewCoverage,
  )
  const missingInputs = prerequisiteIssues(coordination)
  const pendingReviews = coordination.blockers.filter(
    (blocker) => blocker.code === 'review.checkpoint.pending',
  )
  const workerFailed =
    coordination.lifecycle.state === 'blocked' &&
    (coordination.lifecycle.reason_kind === 'executor_failed' ||
      (coordination.lifecycle.reason_kind === 'crash_recovery' &&
        coordination.blockers.some((item) => item.code === 'execution.fresh_recovery')))
  const transport =
    workerFailed && coordination.dispatch.state === 'running'
      ? coordination.blockers.find((item) => item.code === 'execution.transport_recovery')
      : undefined
  const stoppedId = workerFailed ? coordination.lifecycle.reason_ref : null
  const stopped = stoppedId ? executions.find((item) => item.id === stoppedId) : undefined
  const fresh =
    workerFailed &&
    !transport &&
    workUnitsState === 'loaded' &&
    (!dispatch || dispatch.dispatch.state === 'running')
      ? stalledTarget(task, coordination, workUnits)
      : undefined
  const stoppedUnit =
    fresh?.unit ??
    (stopped ? workUnits.find((unit) => unit.id === stopped.work_unit_id) : undefined)
  const interrupted = needsRecoveryChoice(task)
  const needsIntervention = interrupted || (journey.nextTone === 'blocked' && !transport)
  const recoveryGroups = [
    { team: false, items: recoveryBlockers.filter((item) => !isTeamRecoveryCode(item.code)) },
    {
      team: true,
      items: recoveryBlockers.filter(
        (item) =>
          isTeamRecoveryCode(item.code) &&
          (workUnitsState === 'loaded' || !isIntegrationRecoveryCode(item.code)),
      ),
    },
  ].filter((group) => group.items.length)
  const objectiveStage = journey.stages.find((stage) => stage.id === 'objective')
  const workStages = journey.stages.filter(
    (stage) => stage.id === 'execution' || stage.id === 'quality' || stage.id === 'delivery',
  )
  const repositoryPlanUnits = workUnits.filter(
    (unit) =>
      unit.progress_kind === 'planned' && unit.status !== 'cancelled' && unit.requires_integration,
  )
  const planRepositoryProgress =
    workUnitsState === 'loaded' && repositoryPlanUnits.length > 0
      ? `${repositoryPlanUnits.filter((unit) => unit.status === 'completed').length} of ${repositoryPlanUnits.length} planned repository items complete`
      : null
  const activeExecutionCount = new Set(
    workUnits.flatMap((unit) => unit.readiness?.active_execution_ids ?? []),
  ).size
  const decisions = humanDecisionSummary(humanDecisionsState === 'loaded' ? humanDecisions : [])
  const openHumanDecisionCount = decisions.requests
  const activeWorkers =
    workUnitsState === 'loaded'
      ? workUnits.filter(
          (unit) => unit.status === 'open' && unit.readiness?.active_execution_ids.length,
        )
      : []
  const workingWithDecision =
    openHumanDecisionCount > 0 &&
    coordination.dispatch.state === 'running' &&
    task.lifecycle.state === 'active' &&
    !coordination.revoked_at &&
    activeWorkers.length > 0 &&
    !workerFailed &&
    !interrupted &&
    !transport
  const heldIds =
    coordination.review_triage?.flatMap((triage) => triage.retained_hold_finding_ids ?? []) ?? []
  const waits =
    reviewFindingsQuery.data !== undefined &&
    !['done', 'cancelled', 'merging', 'ready_to_merge'].includes(task.lifecycle.state) &&
    coordination.dispatch.state !== 'cancelled'
      ? reviewPrerequisites(reviewFindingItems, humanDecisions, heldIds)
      : []
  const designs = waits.filter((f) => f.disposition === 'wait_for_design')
  const savedDesigns = new Set(
    designs.filter((f) => reviewContext && priorEntry(reviewContext, f)).map((f) => f.id),
  )
  const unsavedCount = designs.length - savedDesigns.size
  const checkingDesign = canManageReviewInputs && designs.length > 0 && !reviewContext
  const needsDesign = canManageReviewInputs && !checkingDesign && unsavedCount > 0
  const evidenceCount = waits.length - designs.length
  const waitIds = new Set(waits.map((f) => f.id))
  const running = coordination.dispatch.state === 'running'
  const evidenceCheckpoint = reviewCheckpoints.find(
    (checkpoint) =>
      checkpoint.reasons?.includes('evidence_search') &&
      ['pending', 'in_review', 'queued'].includes(checkpoint.state) &&
      reviewCoverage.some(
        (repo) =>
          repo.repo_id === checkpoint.repo_id && repo.active_checkpoint_id === checkpoint.id,
      ),
  )
  const showSearch =
    evidenceCheckpoint &&
    running &&
    !openHumanDecisionCount &&
    !journey.escalatedToHuman &&
    !needsIntervention &&
    !transport &&
    !coordination.revoked_at &&
    humanDecisionsState === 'loaded' &&
    reviewCheckpointsState === 'loaded' &&
    reviewCoverageState === 'loaded'
  const searchRunning =
    evidenceCheckpoint?.state === 'in_review' &&
    activeWorkers.some((unit) => evidenceCheckpoint.review_work_unit_ids.includes(unit.id))
  const waitsLead =
    waits.length > 0 &&
    reviewFindingsState === 'loaded' &&
    running &&
    workUnitsState === 'loaded' &&
    humanDecisionsState === 'loaded' &&
    !activeWorkers.length &&
    !executions.some((e) => e.task_id === task.id && e.status === 'running') &&
    !openHumanDecisionCount &&
    !journey.escalatedToHuman &&
    !workerFailed &&
    !interrupted &&
    !transport &&
    !coordination.revoked_at &&
    coordination.turn_count < coordination.max_turns &&
    !recoveryGroups.some((g) => !g.team) &&
    !['requested', 'running', 'failed', 'uncertain'].includes(currentRequest?.state ?? '') &&
    !reviewCoverage.some((r) => r.active_checkpoint_id)
  const continuationError =
    automationIntentsState === 'error' ||
    workUnitsState === 'error' ||
    humanDecisionsState === 'error'
  const requestReferenceRows: ReferenceRow[] = currentRequest
    ? [
        ['Request ID', currentRequest.id],
        ['Plan Artifact', currentRequest.plan_artifact_id],
        ['ReviewReport', reviewFindings?.reportId ?? currentRequest.review_report_artifact_id],
        [
          'ReviewReport digest',
          reviewFindings?.reportDigest ?? currentRequest.review_report_digest,
        ],
        [
          'Reviewer Execution',
          reviewFindings?.producerExecutionId ?? currentRequest.review_producer_execution_id,
        ],
        ['Coordinator Execution', currentRequest.execution_id],
        ['Resumed request', currentRequest.resumes_request_id],
        ['Source', currentRequest.source_subject_id],
        ['Recheck WorkUnit', reviewFindings?.triage?.review_work_unit_id],
        ['Correction WorkUnit', reviewFindings?.reworkIntent?.correction_work_unit_id],
        ['Follow-up review WorkUnit', reviewFindings?.reworkIntent?.review_work_unit_id],
      ]
    : []

  return (
    <section
      className="min-w-0 space-y-4 rounded-lg border border-primary/30 bg-card p-4 sm:p-5"
      aria-labelledby="task-journey-title"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <p className="text-xs font-semibold uppercase tracking-wide text-primary">
            {progress('journey')}
          </p>
          <h2 id="task-journey-title" className="text-lg font-semibold">
            {progress('situation')}
          </h2>
        </div>
      </div>

      <CoordinatorAvailabilityRecoveryPanel key={task.id} taskId={task.id} />
      {missingInputs.length ? (
        <button
          type="button"
          onClick={() => openTaskControl('task-acceptance')}
          className="block rounded-md border border-amber-500/60 bg-amber-500/5 p-3 text-left text-sm underline underline-offset-4"
        >
          {progress('inputsWaiting')} · {progress('inputsSee')} ({missingInputs.length}) ↓
        </button>
      ) : null}

      <div
        role="status"
        aria-live="polite"
        className={`rounded-md border p-3 ${needsIntervention && !waitsLead && !workingWithDecision ? statusClasses.blocked : statusClasses.current}`}
      >
        <div className="flex flex-wrap items-center gap-2">
          <p className="text-xs font-medium uppercase tracking-wide opacity-80">
            {progress('next')} ·{' '}
            {workingWithDecision
              ? progress('teamAndYou')
              : showSearch
                ? text('waitTeam')
                : waitsLead
                  ? needsDesign
                    ? progress('you')
                    : text('waitTeam')
                  : interrupted
                    ? progress('you')
                    : transport
                      ? 'Forge'
                      : journey.nextOwner === 'You'
                        ? progress('you')
                        : journey.nextOwner}
          </p>
          {waitsLead ? (
            <Badge variant="outline">
              {needsDesign ? text('waitDesignCount') : text('waitCount')} ·{' '}
              {needsDesign ? unsavedCount : waits.length}
            </Badge>
          ) : workingWithDecision ? (
            <Badge variant="outline">{progress('workContinues')}</Badge>
          ) : needsIntervention ? (
            <Badge variant="destructive">
              {workerFailed ? text('technicalStop') : progress('blockedAction')}
            </Badge>
          ) : journey.escalatedToHuman ? (
            <Badge variant="destructive">{progress('needsYou')}</Badge>
          ) : null}
        </div>
        <p className="mt-1 break-words text-base font-semibold sm:text-lg">
          {showSearch ? (
            <button
              type="button"
              className="text-left underline underline-offset-4"
              onClick={() => onOpenReview(evidenceCheckpoint.id)}
            >
              {text(
                searchRunning
                  ? 'waitSearchActive'
                  : evidenceCheckpoint.state === 'in_review'
                    ? 'waitSearchReview'
                    : 'waitSearchQueued',
              )}
            </button>
          ) : waitsLead ? (
            checkingDesign ? (
              text(reviewContextError ? 'waitLoadError' : 'waitLoading')
            ) : needsDesign ? (
              text('waitIdle')
            ) : evidenceCount ? (
              text('waitTeamIdle')
            ) : (
              text(savedDesigns.size ? 'waitSavedIdle' : 'waitDesign')
            )
          ) : interrupted ? (
            <button
              type="button"
              className="text-left underline underline-offset-4"
              onClick={() => openTaskControl('task-interrupted-work')}
            >
              {progress('chooseInterrupted')} ↑
            </button>
          ) : transport ? (
            text('transportWait')
          ) : fresh ? (
            text('freshRecoveryTitle')
          ) : (
            journey.nextSummary
          )}
        </p>
        {transport ? <p className="mt-1 text-sm">{transport.message}</p> : null}
        {stoppedId ? (
          <div className="mt-2 flex flex-wrap items-center gap-2 text-sm">
            <span className="break-words">{stoppedUnit?.title ?? text('workerStopped')}</span>
            <Link
              to="/tasks/$taskId/executions/$executionId"
              params={{ taskId: task.id, executionId: stoppedId }}
              className="text-xs underline underline-offset-4"
            >
              {text('seeAttempt')}
            </Link>
          </div>
        ) : null}
        {fresh ? <StalledWorkerRecovery key={fresh.parent.id} task={task} target={fresh} /> : null}
        {activeWorkers.length ? (
          <ul aria-label={text('workersRunning')} className="mt-3 grid gap-2 sm:grid-cols-2">
            {activeWorkers.map((unit) => {
              const model = currentWorkerModel(unit, executions)
              const actor = unit.assigned_actor
                ? resolveActorIdentity(unit.assigned_actor, agents, members, daemons).name
                : null
              return (
                <li key={unit.id}>
                  <button
                    type="button"
                    className="w-full rounded-md border bg-background p-3 text-left text-sm text-foreground hover:border-primary"
                    onClick={() =>
                      onOpenWorkUnit ? onOpenWorkUnit(unit.id) : onOpenAdvancedWork()
                    }
                  >
                    <span className="flex items-center gap-2 text-xs font-medium">
                      <span className="h-2 w-2 rounded-full bg-emerald-500" aria-hidden="true" />
                      {text('workersRunning')} · {unit.role}
                    </span>
                    <strong className="mt-1 block break-words">
                      {model ?? actor ?? unit.role}
                    </strong>
                    <span className="block break-words text-muted-foreground">{unit.title}</span>
                  </button>
                </li>
              )
            })}
          </ul>
        ) : workUnitsState === 'loaded' && !waitsLead ? (
          <p className="mt-2 text-sm opacity-80">{text('noWorkers')}</p>
        ) : null}
        {isCorrectionBudgetFailure(currentRequest) ? (
          <Button
            className="mt-2"
            size="sm"
            variant="outline"
            onClick={() => openTaskControl('task-saved-triage-recovery')}
          >
            Continuar la decisión guardada
          </Button>
        ) : coordination.turn_count >= coordination.max_turns ? (
          <Button
            className="mt-2"
            size="sm"
            variant="outline"
            onClick={() => openTaskControl('task-autonomy-limits')}
          >
            Revisar presupuesto de coordinación
          </Button>
        ) : null}
        {openHumanDecisionCount ? (
          <a
            href="#task-human-decisions"
            className="mt-2 inline-block break-words text-sm font-medium underline underline-offset-4 hover:opacity-80 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            {progress(openHumanDecisionCount === 1 ? 'reviewOneDecision' : 'reviewDecisions', {
              total: openHumanDecisionCount,
            })}
            {decisions.findings > 0
              ? ' · ' +
                progress(decisions.findings === 1 ? 'oneRelatedFinding' : 'relatedFindings', {
                  total: decisions.findings,
                })
              : null}
          </a>
        ) : null}
        {waits.length > 0 ? (
          <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-sm">
            {unsavedCount > 0 && !checkingDesign ? (
              <span>
                {text('waitDesignCount')} · <strong>{unsavedCount}</strong>
              </span>
            ) : null}
            {savedDesigns.size > 0 ? (
              <span>
                {text('waitDesignSaved')} · <strong>{savedDesigns.size}</strong>
              </span>
            ) : null}
            {evidenceCount > 0 ? (
              <span>
                {text('waitEvidenceCount')} · <strong>{evidenceCount}</strong>
              </span>
            ) : null}
            <a className="underline underline-offset-4" href="#task-review-inputs">
              {text('waitLink')}
            </a>
          </div>
        ) : null}
        {humanDecisionsState === 'loaded' &&
        reviewFindingsState === 'loaded' &&
        !needsDesign &&
        !checkingDesign &&
        !interrupted &&
        !openHumanDecisionCount &&
        !journey.escalatedToHuman ? (
          <p className="mt-1 text-sm opacity-80">{text('noPendingAnswers')}</p>
        ) : null}
      </div>

      {pendingCaptures.map((decision) =>
        waitIds.has(decision.capture_finding_id!) ? null : renderCapture(decision, false),
      )}
      {reviewFindingsState === 'error' ? (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-destructive/40 p-3 text-sm"
        >
          <span>{progress(reviewFindingsQuery.data ? 'findingsStale' : 'findingsFailed')}</span>
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={reviewFindingsQuery.isFetching}
            onClick={() => void reviewFindingsQuery.refetch()}
          >
            {progress('retryFindings')}
          </Button>
        </div>
      ) : null}
      {waits.length ? (
        <ReviewPrerequisites
          stale={reviewFindingsState !== 'loaded'}
          checking={reviewCoverageState === 'loading' || reviewCheckpointsState === 'loading'}
          task={task}
          waits={waits}
          renderCapture={(id) => {
            const decision = pendingCaptures.find((entry) => entry.capture_finding_id === id)
            return decision ? renderCapture(decision, true) : null
          }}
          savedDesigns={savedDesigns}
          checkingDesign={checkingDesign}
          coverage={reviewCoverage}
          checkpoints={reviewCheckpoints}
          canManage={canManageReviewInputs && humanDecisionsState === 'loaded'}
          canRequest={
            running && reviewCheckpointsState === 'loaded' && reviewCoverageState === 'loaded'
          }
          onOpenFinding={onOpenFinding}
          onOpenReview={onOpenReview}
          onOpenResults={onOpenResults}
        />
      ) : null}
      <TaskProgress
        key={`progress-${task.id}`}
        projectId={task.project_id}
        lifecycle={task.lifecycle.state}
        units={workUnits}
        state={workUnitsState}
        dispatch={dispatch?.work_units}
        findings={reviewFindingItems}
        totalFindings={reviewFindingsQuery.data?.total_findings}
        findingsState={reviewFindingsState}
        pendingRisks={
          reviewFindingsState !== 'loaded' && reviewCoverageState === 'loaded'
            ? reviewCoverage.reduce(
                (total, repo) => ({
                  p0: total.p0 + (repo.open_findings?.p0 ?? 0),
                  p1: total.p1 + (repo.open_findings?.p1 ?? 0),
                  p2: total.p2 + (repo.open_findings?.p2 ?? 0),
                  p3: total.p3 + (repo.open_findings?.p3 ?? 0),
                }),
                { p0: 0, p1: 0, p2: 0, p3: 0 },
              )
            : undefined
        }
        onOpen={onOpenWorkUnit ?? onOpenAdvancedWork}
        onReview={() => onOpenReview(null, 'review-findings-title')}
      />

      {reviewFindingsState === 'loaded' ? (
        <ReviewPriorities
          findings={reviewFindingItems.filter((f) => !waitIds.has(f.id))}
          heldIds={heldIds}
          decisions={humanDecisions}
          units={workUnits}
          unitsState={workUnitsState}
          onOpenFinding={onOpenFinding}
        />
      ) : null}

      {(recoveryGroups.length > 0 || pendingReviews.length > 0) &&
      !['done', 'cancelled', 'merging', 'ready_to_merge'].includes(task.lifecycle.state) ? (
        <section aria-label="Actions needed to continue" className="space-y-3">
          {recoveryGroups.map(({ team, items }) => (
            <div
              key={String(team)}
              className={
                team
                  ? 'rounded-md border bg-muted/20 p-3'
                  : 'rounded-md border border-amber-400/60 bg-amber-50/60 p-3 dark:bg-amber-950/20'
              }
            >
              <h3 className="mb-2 text-sm font-semibold">
                {team ? text('teamQueue') : text('operatorControls')} · {items.length}
              </h3>
              <ul className="space-y-2">
                {items.map((blocker, index) => (
                  <li key={`${blocker.code}:${index}`} className="rounded border bg-background p-3">
                    <p className="text-sm font-medium">{blocker.summary}</p>
                    {!team || blocker.reviewStage === 'findings' ? (
                      <p className="mt-1 text-xs text-muted-foreground">
                        {blocker.target === 'retry'
                          ? 'New starts are fenced by the failure retry budget. Open its exact recovery controls; the coordinator turn budget is separate.'
                          : blocker.target === 'decision'
                            ? 'Your answer remains saved. Inspect the recovery control in Decisions for you; a running reviewer does not apply the failed continuation.'
                            : blocker.target === 'team'
                              ? 'Automatic range review needs one eligible active member in the Task reviewer role. After changing the team, save the coordination authorization again if Forge requests it.'
                              : blocker.target === 'work'
                                ? isIntegrationRecoveryCode(blocker.code)
                                  ? 'The stage names the current wait. Reconciliation, integration and independent review are separate steps; completion of one does not complete the others.'
                                  : 'The completed result has a terminal integration conflict. Code reconciliation is required; repeating the same recorded attempt cannot resolve it.'
                                : blocker.code === 'integration.recovery.reviewing'
                                  ? blocker.reviewStage === 'findings'
                                    ? 'The review has returned findings. Open its report and the recorded correction decisions; recovery is waiting for those findings to be resolved.'
                                    : 'Reconciliation is complete. Open the independent checkpoint to see its reviewer, report or exact blocker.'
                                  : blocker.code === 'review.checkpoint.blocked'
                                    ? blocker.detail
                                    : blocker.code.startsWith('review.report_repair.')
                                      ? blocker.detail
                                      : blocker.detail}
                      </p>
                    ) : null}
                    {blocker.reviewStage === 'waiting' &&
                    !blocker.checkpointId &&
                    blocker.candidate ? (
                      <p className="mt-1 text-xs text-muted-foreground">
                        No review is recorded for the current revision{' '}
                        {blocker.candidate.slice(0, 8)} yet.
                      </p>
                    ) : null}
                    {blocker.coveredResults && blocker.coveredResults.length > 1 ? (
                      <ul
                        className="mt-2 list-disc space-y-1 pl-4 text-sm"
                        aria-label="Results covered by this review"
                      >
                        {blocker.coveredResults.map((title, resultIndex) => (
                          <li key={resultIndex}>{title}</li>
                        ))}
                      </ul>
                    ) : null}
                    <Button
                      className="mt-2"
                      size="sm"
                      variant="outline"
                      onClick={() => {
                        if (blocker.target === 'retry') openTaskControl('task-retry-exhaustions')
                        else if (blocker.target === 'decision')
                          openTaskControl('task-human-decisions')
                        else if (blocker.target === 'team') {
                          if (onOpenTaskRole) onOpenTaskRole(blocker.taskRoleId)
                          else onOpenAdvancedWork()
                        } else if (blocker.target === 'review') {
                          if (blocker.code === 'review.checkpoint.limit_reached')
                            onOpenReview(null, 'task-review-budget')
                          else if (!blocker.checkpointId && blocker.repositoryId)
                            onOpenReview(null, `review-repository-${blocker.repositoryId}`)
                          else onOpenReview(blocker.checkpointId)
                        } else if (blocker.workUnitId && onOpenWorkUnit)
                          onOpenWorkUnit(blocker.workUnitId)
                        else onOpenAdvancedWork()
                      }}
                    >
                      {blocker.target === 'retry'
                        ? 'Open failure retry recovery'
                        : blocker.target === 'decision'
                          ? 'Recover saved answer'
                          : blocker.target === 'team'
                            ? 'Review reviewer assignment'
                            : blocker.target === 'review'
                              ? blocker.code === 'integration.recovery.reviewing'
                                ? blocker.checkpointId
                                  ? 'Open independent review'
                                  : 'View repository review'
                                : blocker.code === 'review.checkpoint.blocked'
                                  ? 'Inspect blocked review'
                                  : blocker.code.startsWith('review.report_repair.')
                                    ? 'Inspect reviewer report recovery'
                                    : 'Review checkpoint policy'
                              : isIntegrationRecoveryCode(blocker.code)
                                ? [
                                    'integration.recovery.queued',
                                    'integration.recovery.planning',
                                  ].includes(blocker.code)
                                  ? 'View completed result'
                                  : 'View recovery work'
                                : blocker.code === 'integration.conflict'
                                  ? 'Inspect integration conflict'
                                  : 'Inspect integration'}
                    </Button>
                    {blocker.target !== 'review' || team ? (
                      <details className="mt-2 text-xs text-muted-foreground">
                        <summary className="cursor-pointer">Technical details</summary>
                        <p className="mt-1 break-words">{blocker.detail}</p>
                      </details>
                    ) : null}
                  </li>
                ))}
              </ul>
            </div>
          ))}
          {pendingReviews.length ? (
            <div className="space-y-2">
              <p className="text-sm text-muted-foreground">
                {text('waitReview')} · {pendingReviews.length}{' '}
                <button type="button" className="underline" onClick={() => onOpenReview()}>
                  {text('openReviews')}
                </button>
              </p>
              {reviewCoverage
                .filter((repo) => repo.waiting_work_unit_ids?.length)
                .map((repo) => {
                  const earlier = reviewCheckpoints.find(
                    (item) =>
                      item.repo_id === repo.repo_id &&
                      item.head_commit !== repo.candidate_commit &&
                      ['in_review', 'pending'].includes(item.state) &&
                      item.review_work_unit_ids.some((id) =>
                        workUnits.some(
                          (unit) => unit.id === id && unit.readiness.active_execution_ids.length,
                        ),
                      ),
                  )
                  return (
                    <button
                      key={repo.repo_id}
                      className="block text-left text-sm underline underline-offset-4"
                      onClick={() => onOpenReview(null, `review-repository-${repo.repo_id}`)}
                    >
                      <RepositoryIdentity repoId={repo.repo_id} /> ·{' '}
                      {repo.waiting_work_unit_ids?.length} {text('waiting')} ·{' '}
                      {repo.candidate_commit?.slice(0, 8) ?? 'Unpinned revision'}
                      {earlier
                        ? ` · ${text('earlierReview')} ${earlier.head_commit.slice(0, 8)}`
                        : ''}
                    </button>
                  )
                })}
            </div>
          ) : null}
        </section>
      ) : null}

      {continuationError ? (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-amber-400/60 bg-amber-50 p-3 text-sm text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100"
        >
          <p className="min-w-0 break-words">
            Some supporting records could not be loaded. Retry before deciding that work is missing.
          </p>
          <Button
            size="sm"
            variant="outline"
            disabled={reworkAutomationQuery.isFetching || humanDecisionsQuery.isFetching}
            onClick={() => {
              if (automationIntentsState === 'error') void reworkAutomationQuery.refetch()
              if (workUnitsState === 'error') onRetryWorkUnits()
              if (humanDecisionsState === 'error') void humanDecisionsQuery.refetch()
            }}
          >
            Retry continuation evidence
          </Button>
        </div>
      ) : null}

      <details className={disclosureClass}>
        <summary>Progress and technical details</summary>
        <div className="mt-3 space-y-3">
          {!transport ? (
            <p className="break-words text-sm text-muted-foreground">{journey.nextDetail}</p>
          ) : null}
          {objectiveStage ? (
            <p className="text-xs text-muted-foreground">Team · {objectiveStage.summary}</p>
          ) : null}
          <div className="space-y-1">
            <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
              Work state
            </h3>
            <dl className="grid min-w-0 gap-2 sm:grid-cols-3">
              {workStages.map((stage) => (
                <div
                  key={stage.id}
                  className="min-w-0 rounded-md border border-border-subtle bg-background/50 p-2"
                >
                  <dt className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
                    {workStageLabels[stage.id] ?? stage.title}
                  </dt>
                  <dd className="mt-0.5 break-words text-sm font-medium">
                    {stage.id === 'execution' && planRepositoryProgress
                      ? planRepositoryProgress
                      : stage.summary}
                  </dd>
                  {stage.id === 'execution' && workUnitsState === 'loaded' ? (
                    <dd className="mt-0.5 text-xs text-muted-foreground">
                      {activeExecutionCount} active worker executions
                    </dd>
                  ) : null}
                  <dd className="mt-0.5 text-xs text-muted-foreground">
                    {statusLabels[stage.status]}
                  </dd>
                </div>
              ))}
            </dl>
          </div>

          {currentRequest ? (
            <details className={disclosureClass}>
              <summary>Request and evidence</summary>
              <div className="mt-2 space-y-2">
                <div className="flex flex-wrap items-center gap-2">
                  <Badge variant="outline">{requestKindLabel}</Badge>
                  {requestStateLabel ? <Badge variant="outline">{requestStateLabel}</Badge> : null}
                </div>
                {reviewFindings?.triage ? (
                  <p className="break-words text-muted-foreground">
                    Coordinator disposition ·{' '}
                    {reviewFindings.triage.disposition.replaceAll('_', ' ')}
                  </p>
                ) : typedRequest ? (
                  <>
                    <p className="break-words font-medium">{typedRequest.action.summary}</p>
                    <p className="break-words text-muted-foreground">
                      {typedRequest.action.detail}
                    </p>
                  </>
                ) : null}
                <ReferenceList rows={requestReferenceRows} />
                <p className="text-xs text-muted-foreground">
                  Supporting records · Review findings {dataStateLabel(reviewFindingsState)} · Human
                  decisions {dataStateLabel(humanDecisionsState)} · Correction continuation{' '}
                  {dataStateLabel(automationIntentsState)} · WorkUnits{' '}
                  {dataStateLabel(workUnitsState)}
                </p>
              </div>
            </details>
          ) : null}

          {reviewFindings?.findingProgress.length ? (
            <details className={disclosureClass}>
              <summary>Open review findings ({reviewFindings.findingProgress.length})</summary>
              <div className="mt-2 space-y-2">
                {reviewFindings.humanDecisionState !== 'loaded' ? (
                  <p className="break-words text-xs text-muted-foreground">
                    Human decision records are {dataStateLabel(reviewFindings.humanDecisionState)}.
                    No finding is marked held from an earlier answer.
                  </p>
                ) : null}
                <ul className="space-y-2">
                  {reviewFindings.findingProgress.map((progress) => (
                    <li key={progress.finding.id} className="min-w-0 rounded-md border p-2">
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <Badge variant={progress.blocking ? 'destructive' : 'outline'}>
                          {progress.finding.severity}
                        </Badge>
                        <span className="min-w-0 break-words font-medium">
                          {progress.finding.title}
                        </span>
                      </div>
                      <p className="mt-1 break-words text-xs text-muted-foreground">
                        {progress.statusLabel}.
                        {progress.blocking ? ' Blocks review coverage and dependent work.' : ''}
                      </p>
                      <details className="mt-1 text-xs text-muted-foreground">
                        <summary className="w-fit cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                          Exact finding references
                        </summary>
                        <ReferenceList
                          rows={[
                            ['Finding', progress.finding.id],
                            ['ReviewReport', progress.finding.report_artifact_id],
                            ['Range', progress.finding.range_id],
                            [
                              'Correction WorkUnits',
                              progress.correctionWorkUnitIds.join(', ') || null,
                            ],
                          ]}
                        />
                      </details>
                    </li>
                  ))}
                </ul>
              </div>
            </details>
          ) : null}

          {blockerGroups.length ? (
            <details className={disclosureClass}>
              <summary>
                Blocker evidence ({journey.blockerDetails.length} records · {blockerGroups.length}{' '}
                {blockerGroups.length === 1 ? 'group' : 'groups'})
              </summary>
              <ul className="mt-2 space-y-2">
                {blockerGroups.map((group, index) => (
                  <li key={`${group.key}:${index}`} className="min-w-0">
                    <p className="break-words font-medium">{group.primary}</p>
                    <details className="mt-1 text-xs text-muted-foreground">
                      <summary className="w-fit cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                        Exact blocker records ({group.originals.length})
                      </summary>
                      <ul className="mt-1 space-y-1">
                        {group.originals.map((blocker, originalIndex) => (
                          <li
                            key={`${blocker.summary}:${originalIndex}`}
                            className="min-w-0 break-words"
                          >
                            <p className="break-words opacity-90">
                              {blocker.detail ?? blocker.summary}
                            </p>
                          </li>
                        ))}
                      </ul>
                    </details>
                  </li>
                ))}
              </ul>
            </details>
          ) : null}

          <details className={disclosureClass}>
            <summary>Stage details</summary>
            <ol
              className="mt-2 grid min-w-0 gap-2 sm:grid-cols-2 xl:grid-cols-5"
              aria-label="Task stages"
            >
              {journey.stages.map((stage, index) => (
                <StageCard key={stage.id} stage={stage} index={index} />
              ))}
            </ol>
            <div className="mt-3 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
              <Button size="sm" variant="outline" onClick={() => onOpenReview()}>
                Review
              </Button>
              <Button size="sm" variant="outline" onClick={onOpenResults}>
                Results
              </Button>
              <Button size="sm" variant="outline" onClick={onOpenAdvancedWork}>
                Advanced work
              </Button>
              <Link
                to="/projects/$projectId/settings/$tab"
                params={{ projectId: task.project_id, tab: 'workers' }}
                className="underline-offset-4 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                Project team &amp; templates
              </Link>
              <span aria-hidden="true">·</span>
              <span>Lifecycle: {task.lifecycle.state.replaceAll('_', ' ')}</span>
            </div>
          </details>
        </div>
      </details>
    </section>
  )
}
