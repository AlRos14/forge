import { Link } from '@tanstack/react-router'
import {
  useTaskHumanDecisionsQuery,
  useTaskInterventionsQuery,
  useTaskQualityRequestsQuery,
  useTaskReviewFindingsQuery,
  useTaskReworkAutomationQuery,
} from '@/api/hooks'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { resolveActorIdentity } from '@/features/task-roles/ActorIdentity'
import type {
  AgentResponse,
  DaemonResponse,
  GateResponse,
  ProjectMemberResponse,
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  ReviewLineResponse,
  Task,
  TaskCoordinationOverviewResponse,
  TaskLaunchPreflightResponse,
  WorkUnitResponse,
} from '@/types/generated'
import { deriveJourney, type JourneyStage, type JourneyStageStatus } from './task-journey'
import {
  coordinationRequestKindLabel,
  deriveTypedCoordinationProjection,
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

export function TaskJourneyPanel({
  task,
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
  onOpenReview,
  onOpenResults,
}: {
  task: Task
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
  onOpenReview: () => void
  onOpenResults: () => void
}) {
  const qualityQuery = useTaskQualityRequestsQuery(task.id)
  const interventionsQuery = useTaskInterventionsQuery(task.id)
  const reworkAutomationQuery = useTaskReworkAutomationQuery(task.id)
  const reviewFindingsQuery = useTaskReviewFindingsQuery(task.id)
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
  const humanDecisions = humanDecisionsQuery.data?.items ?? []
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
  const currentRequest = coordination.latest_request
  const requestKindLabel = coordinationRequestKindLabel(currentRequest)
  const typedRequest = deriveTypedCoordinationProjection(coordination, currentRequest)
  const blockers = journey.blockerDetails

  return (
    <section
      className="min-w-0 space-y-4 rounded-lg border border-primary/30 bg-card p-4 sm:p-5"
      aria-labelledby="task-journey-title"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <p className="text-xs font-semibold uppercase tracking-wide text-primary">
            Guided Task flow
          </p>
          <h2 id="task-journey-title" className="text-lg font-semibold">
            Objective to delivery
          </h2>
          <p className="mt-1 text-sm text-muted-foreground">
            A projection of durable Task facts. It never treats an Execution count or a local UI
            state as progress.
          </p>
        </div>
        <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="outline" onClick={onOpenReview}>
            Review
          </Button>
          <Button size="sm" variant="outline" onClick={onOpenResults}>
            Results
          </Button>
        </div>
      </div>

      <div
        role="status"
        aria-live="polite"
        className={`rounded-md border p-3 ${journey.escalatedToHuman ? statusClasses.blocked : statusClasses.current}`}
      >
        <p className="text-xs font-medium uppercase tracking-wide opacity-80">
          Who acts now · {journey.nextOwner}
        </p>
        <p className="mt-1 break-words text-sm font-semibold">{journey.nextSummary}</p>
        <p className="mt-1 break-words text-sm opacity-90">{journey.nextDetail}</p>
        {journey.activeActors.length ? (
          <p className="mt-2 break-words text-xs opacity-80">
            Executing actors:{' '}
            {journey.activeActors
              .map(
                (actor) =>
                  `${resolveActorIdentity(actor, agents, members, daemons).name} (${actor.kind})`,
              )
              .join(', ')}
            . Exact references are listed in Work and next step.
          </p>
        ) : null}
      </div>

      {currentRequest ? (
        <section
          className="min-w-0 space-y-2 rounded-md border bg-background/50 p-3"
          aria-label="Current coordination request"
        >
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
              Current request · {requestKindLabel}
            </p>
            <Badge variant="outline">
              {reviewFindings?.stateLabel ??
                typedRequest?.stateLabel ??
                currentRequest.state.replaceAll('_', ' ')}
            </Badge>
          </div>
          {reviewFindings ? (
            <>
              {reviewFindings.triage ? (
                <p className="text-sm text-muted-foreground">
                  Coordinator disposition · {reviewFindings.triage.disposition}. The next step is
                  derived from its linked durable continuation records.
                </p>
              ) : null}
              <details className="text-xs text-muted-foreground">
                <summary className="w-fit cursor-pointer">Evidence</summary>
                <div className="mt-2 space-y-1 break-all">
                  <p>Request ID: {currentRequest.id}</p>
                  <p>ReviewReport: {reviewFindings.reportId ?? 'source unavailable'}</p>
                  <p>ReviewReport digest: {reviewFindings.reportDigest ?? 'source unavailable'}</p>
                  <p>
                    Reviewer producer Execution:{' '}
                    {reviewFindings.producerExecutionId ?? 'source unavailable'}
                  </p>
                  {currentRequest.execution_id ? (
                    <p>Coordinator Execution: {currentRequest.execution_id}</p>
                  ) : null}
                  {reviewFindings.triage?.review_work_unit_id ? (
                    <p>Recheck WorkUnit: {reviewFindings.triage.review_work_unit_id}</p>
                  ) : null}
                  {reviewFindings.reworkIntent?.correction_work_unit_id ? (
                    <p>
                      Correction WorkUnit: {reviewFindings.reworkIntent.correction_work_unit_id}
                    </p>
                  ) : null}
                  {reviewFindings.reworkIntent?.review_work_unit_id ? (
                    <p>
                      Follow-up review WorkUnit: {reviewFindings.reworkIntent.review_work_unit_id}
                    </p>
                  ) : null}
                </div>
              </details>
            </>
          ) : typedRequest ? (
            <>
              <p className="text-sm font-medium">{typedRequest.action.summary}</p>
              <p className="text-sm text-muted-foreground">{typedRequest.action.detail}</p>
              <details className="text-xs text-muted-foreground">
                <summary className="w-fit cursor-pointer">Evidence</summary>
                <div className="mt-2 space-y-1 break-all">
                  <p>Request ID: {currentRequest.id}</p>
                  {currentRequest.resumes_request_id ? (
                    <p>Paused request: {currentRequest.resumes_request_id}</p>
                  ) : null}
                  {currentRequest.source_subject_id ? (
                    <p>Source: {currentRequest.source_subject_id}</p>
                  ) : null}
                  {currentRequest.execution_id ? (
                    <p>Coordinator Execution: {currentRequest.execution_id}</p>
                  ) : null}
                </div>
              </details>
            </>
          ) : (
            <details className="text-xs text-muted-foreground">
              <summary className="w-fit cursor-pointer">Evidence</summary>
              <p className="mt-2 break-all">Request ID: {currentRequest.id}</p>
            </details>
          )}
          {(reviewFindings || typedRequest) &&
          (automationIntentsState === 'error' ||
            workUnitsState === 'error' ||
            reviewFindingsState === 'error' ||
            humanDecisionsState === 'error') ? (
            <Button
              size="sm"
              variant="outline"
              disabled={
                reworkAutomationQuery.isFetching ||
                reviewFindingsQuery.isFetching ||
                humanDecisionsQuery.isFetching
              }
              onClick={() => {
                if (automationIntentsState === 'error') void reworkAutomationQuery.refetch()
                if (workUnitsState === 'error') onRetryWorkUnits()
                if (reviewFindingsState === 'error') void reviewFindingsQuery.refetch()
                if (humanDecisionsState === 'error') void humanDecisionsQuery.refetch()
              }}
            >
              Retry continuation evidence
            </Button>
          ) : null}
        </section>
      ) : null}

      {reviewFindings?.findingProgress.length ? (
        <section
          className="min-w-0 space-y-2 rounded-md border bg-background/50 p-3"
          aria-labelledby="journey-findings-title"
        >
          <div className="flex flex-wrap items-center gap-2">
            <h3 id="journey-findings-title" className="text-sm font-semibold">
              Open review findings
            </h3>
            <Badge variant="outline">{reviewFindings.findingProgress.length} open</Badge>
          </div>
          {reviewFindings.pendingHumanDecision ? (
            <p className="break-words text-sm text-amber-800 dark:text-amber-200">
              Human question pending: {reviewFindings.pendingHumanDecision.question}
            </p>
          ) : reviewFindings.humanDecisionState === 'loaded' ? (
            <p className="text-xs text-muted-foreground">
              No Human question is pending in the loaded decision records. Held findings remain
              open; they are not resolved or approved.
            </p>
          ) : (
            <p className="text-xs text-muted-foreground">
              {reviewFindings.humanDecisionState === 'error'
                ? 'Human decision records could not be loaded. Forge does not infer that a finding is held, pending, or resolved.'
                : 'Human decision records are loading. Forge does not infer that a finding is held, pending, or resolved yet.'}
            </p>
          )}
          <ul className="space-y-2">
            {reviewFindings.findingProgress.slice(0, 5).map((progress) => (
              <li key={progress.finding.id} className="min-w-0 rounded-md border p-2 text-sm">
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <Badge variant={progress.blocking ? 'destructive' : 'outline'}>
                    {progress.finding.severity}
                  </Badge>
                  <span className="min-w-0 break-words font-medium">{progress.finding.title}</span>
                </div>
                <p className="mt-1 break-words text-xs text-muted-foreground">
                  {progress.statusLabel}.
                  {progress.blocking
                    ? ' This finding still blocks review coverage and dependent work.'
                    : ''}
                </p>
                <details className="mt-1 text-xs text-muted-foreground">
                  <summary className="w-fit cursor-pointer">Finding source references</summary>
                  <div className="mt-1 space-y-1 break-all">
                    <p>Finding: {progress.finding.id}</p>
                    <p>ReviewReport: {progress.finding.report_artifact_id}</p>
                    <p>Range: {progress.finding.range_id}</p>
                    {progress.correctionWorkUnitIds.length ? (
                      <p>Correction WorkUnits: {progress.correctionWorkUnitIds.join(', ')}</p>
                    ) : null}
                  </div>
                </details>
              </li>
            ))}
          </ul>
          {reviewFindings.findingProgress.length > 5 ? (
            <p className="text-xs text-muted-foreground">
              {reviewFindings.findingProgress.length - 5} more open finding
              {reviewFindings.findingProgress.length - 5 === 1 ? '' : 's'} are listed in Review.
            </p>
          ) : null}
        </section>
      ) : null}

      {blockers.length ? (
        <div
          className="rounded-md border border-amber-400/60 bg-amber-50 p-3 text-sm text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100"
          aria-labelledby="journey-blockers-title"
        >
          <h3 id="journey-blockers-title" className="font-medium">
            {journey.activeActors.length
              ? 'Other work is waiting'
              : 'Why Forge is stopped or waiting'}
          </h3>
          <ul className="mt-1 list-disc space-y-1 pl-5">
            {blockers.slice(0, 4).map((blocker, index) => (
              <li key={`${blocker.summary}:${index}`} className="break-words">
                <span>{blocker.summary}</span>
                {blocker.detail && blocker.detail !== blocker.summary ? (
                  <details className="mt-1 text-xs">
                    <summary className="w-fit cursor-pointer">Technical details</summary>
                    <p className="mt-1 break-all opacity-90">{blocker.detail}</p>
                  </details>
                ) : null}
              </li>
            ))}
          </ul>
          {blockers.length > 4 ? (
            <p className="mt-1 text-xs opacity-80">
              {blockers.length - 4} more blocker
              {blockers.length - 4 === 1 ? '' : 's'} are listed in the panels below.
            </p>
          ) : null}
        </div>
      ) : null}

      <ol className="grid min-w-0 gap-2 sm:grid-cols-2 xl:grid-cols-5" aria-label="Task stages">
        {journey.stages.map((stage, index) => (
          <StageCard key={stage.id} stage={stage} index={index} />
        ))}
      </ol>

      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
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
        <span>·</span>
        <span>Lifecycle: {task.lifecycle.state.replaceAll('_', ' ')}</span>
      </div>
    </section>
  )
}
