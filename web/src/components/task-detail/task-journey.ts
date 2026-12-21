import type {
  GateResponse,
  HumanDecisionResponse,
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  ReviewFindingResponse,
  ReviewLineResponse,
  Task,
  TaskCoordinationOverviewResponse,
  TaskDispatchIntentResponse,
  TaskInterventionResponse,
  TaskQualityRequestResponse,
  TaskReworkAutomationIntentResponse,
  WorkUnitResponse,
} from '@/types/generated'
import {
  conciseBlockerText,
  conciseCoordinationBlocker,
  coordinationRoleLabel,
  derivePlanExecutionAction,
  dispatchStateLabel,
  deriveCoordinationNextAction,
  deriveTypedCoordinationProjection,
  isTurnBudgetExhausted,
  readableCoordinationCode,
} from './task-coordination-status'
import { deriveReviewFindingsProjection, type ReviewFindingsDataState } from './task-review-triage'

export type JourneyStageStatus = 'done' | 'current' | 'waiting' | 'blocked' | 'not_started'

export type JourneyStage = {
  id: 'objective' | 'plan' | 'execution' | 'quality' | 'delivery'
  title: string
  status: JourneyStageStatus
  summary: string
  detail: string
}

export type JourneyInput = {
  task: Task
  coordination: TaskCoordinationOverviewResponse
  dispatch: TaskDispatchIntentResponse | undefined
  workUnits: WorkUnitResponse[]
  reviewLines: ReviewLineResponse[]
  reviewCheckpoints?: ReviewCheckpointResponse[]
  reviewCheckpointsState?: ReviewFindingsDataState
  reviewCoverage?: RepoReviewCoverageResponse[]
  reviewCoverageState?: ReviewFindingsDataState
  gates: GateResponse[]
  qualityRequests: TaskQualityRequestResponse[]
  interventions: TaskInterventionResponse[]
  reviewAutomationIntents?: TaskReworkAutomationIntentResponse[]
  reviewAutomationIntentsState?: ReviewFindingsDataState
  workUnitsState?: ReviewFindingsDataState
  reviewFindings?: ReviewFindingResponse[]
  reviewFindingsState?: ReviewFindingsDataState
  humanDecisions?: HumanDecisionResponse[]
  humanDecisionsState?: ReviewFindingsDataState
}

export type JourneyProjection = {
  stages: JourneyStage[]
  nextOwner: string
  nextSummary: string
  nextDetail: string
  nextTone: ReturnType<typeof deriveCoordinationNextAction>['tone']
  escalatedToHuman: boolean
  blockers: string[]
  blockerDetails: Array<{ summary: string; detail: string | null }>
  activeActors: Array<NonNullable<WorkUnitResponse['assigned_actor']>>
}

function plural(count: number, singular: string, pluralValue = `${singular}s`) {
  return `${count} ${count === 1 ? singular : pluralValue}`
}

export function deriveJourney(input: JourneyInput): JourneyProjection {
  const {
    task,
    coordination,
    dispatch,
    workUnits,
    reviewLines,
    gates,
    qualityRequests,
    interventions,
  } = input
  const workUnitsUnavailable =
    input.workUnitsState === 'loading' || input.workUnitsState === 'error'
  const currentUnits = workUnits.filter((unit) => unit.status !== 'cancelled')
  const cancelledUnitIds = new Set(
    workUnits.filter((unit) => unit.status === 'cancelled').map((unit) => unit.id),
  )
  const currentReviewLines = reviewLines.filter(
    (line) => !cancelledUnitIds.has(line.current_work_unit_id),
  )
  const activeUnits = workUnits.filter((unit) => unit.status === 'open')
  const completedUnits = workUnits.filter((unit) => unit.status === 'completed')
  const activeExecutionUnits = activeUnits.filter(
    (unit) => (unit.readiness?.active_execution_ids.length ?? 0) > 0,
  )
  const awaitingIntegrationUnits = completedUnits.filter(
    (unit) => unit.requires_integration && unit.readiness?.awaiting_integration === true,
  )
  const reviewRoleNames = new Set(
    coordination.team
      .filter((role) => role.capabilities.includes('formal_review'))
      .map((role) => role.role),
  )
  const openExecutionUnits = activeUnits.filter((unit) => !reviewRoleNames.has(unit.role))
  const lifecycleOverridesCoordination =
    task.lifecycle.state === 'done' ||
    task.lifecycle.state === 'ready_to_merge' ||
    task.lifecycle.state === 'merging'
  const paused =
    !lifecycleOverridesCoordination &&
    (dispatch?.state === 'paused' || coordination.dispatch.state === 'paused')
  const cancelled =
    task.lifecycle.state === 'cancelled' ||
    (!lifecycleOverridesCoordination && coordination.dispatch.state === 'cancelled')
  const done = task.lifecycle.state === 'done'
  const plan = coordination.latest_plan
  const request = coordination.latest_request
  const planExecutionAction = derivePlanExecutionAction(
    coordination,
    plan,
    workUnits,
    input.workUnitsState,
  )
  const reviewAutomationIntents = input.reviewAutomationIntents ?? []
  const reviewFindings = deriveReviewFindingsProjection({
    overview: coordination,
    request,
    automationIntents: reviewAutomationIntents,
    automationIntentsState: input.reviewAutomationIntentsState,
    workUnits,
    workUnitsState: input.workUnitsState,
    reviewFindings: input.reviewFindings,
    reviewFindingsState: input.reviewFindingsState,
    humanDecisions: input.humanDecisions,
    humanDecisionsState: input.humanDecisionsState,
  })
  const typedRequest = deriveTypedCoordinationProjection(coordination, request)
  const next = deriveCoordinationNextAction(coordination, request, plan, {
    reviewCheckpoints: input.reviewCheckpoints,
    reviewCoverage: input.reviewCoverage,
    automationIntents: reviewAutomationIntents,
    automationIntentsState: input.reviewAutomationIntentsState,
    workUnits,
    workUnitsState: input.workUnitsState,
    reviewFindings: input.reviewFindings,
    reviewFindingsState: input.reviewFindingsState,
    humanDecisions: input.humanDecisions,
    humanDecisionsState: input.humanDecisionsState,
  })
  const escalatedQuality = qualityRequests.filter((item) => item.state === 'requires_human')
  const escalatedInterventions = interventions.filter((item) => item.state === 'requires_human')
  const escalatedToHuman =
    !lifecycleOverridesCoordination &&
    (escalatedQuality.length > 0 ||
      escalatedInterventions.length > 0 ||
      reviewFindings?.escalatedToHuman === true)
  const openReview = currentReviewLines.filter((line) => line.latest_verdict !== 'pass')
  const maxRevision = currentReviewLines.reduce((max, line) => Math.max(max, line.revision), 0)
  const activeRoleMembers = coordination.team.flatMap((role) =>
    role.members.filter((member) => member.status === 'active'),
  )
  const activeActors = [
    ...new Map(
      activeExecutionUnits
        .map((unit) => unit.assigned_actor)
        .filter((actor): actor is NonNullable<typeof actor> => Boolean(actor))
        .map((actor) => [`${actor.kind}:${actor.id}`, actor]),
    ).values(),
  ]

  const objective: JourneyStage = {
    id: 'objective',
    title: 'Objective and team',
    status: coordination.team.length ? 'done' : 'blocked',
    summary: coordination.team.length
      ? `${plural(coordination.team.length, 'role')} · ${plural(activeRoleMembers.length, 'active member')}`
      : 'No Task role is available',
    detail: coordination.coordinator
      ? `Coordinator: ${coordination.coordinator.display_name} (${coordination.coordinator.harness ?? 'harness unavailable'})`
      : 'No coordinator is saved. You can still use manual planning.',
  }

  let planStage: JourneyStage
  if (cancelled) {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'blocked',
      summary: 'Task cancelled',
      detail: 'No new preparation or materialization is admitted.',
    }
  } else if (coordination.revoked_at) {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'blocked',
      summary: 'Authorization revoked',
      detail: 'Existing plans and WorkUnits are preserved; re-authorize to prepare more work.',
    }
  } else if (coordination.mode === 'manual') {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: currentUnits.length ? 'done' : 'current',
      summary: currentUnits.length ? 'Manual plan recorded' : 'Manual planning',
      detail: currentUnits.length
        ? `${plural(currentUnits.length, 'WorkUnit')} prepared outside automatic coordination.`
        : 'Create or edit roles and WorkUnits in Advanced work, or authorize guided preparation.',
    }
  } else if (coordination.project_plan_batch_scope) {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: plan?.materialization ? 'done' : plan ? 'current' : 'not_started',
      summary: plan?.materialization
        ? 'Project batch plan materialized'
        : plan
          ? 'Project batch controls this plan'
          : 'Project batch owns coordination',
      detail:
        'Generic Task approve, execute, and retry actions are unavailable for a batch-minted authorization. Continue through the Project batch controls.',
    }
  } else if (reviewFindings) {
    const triaged = request?.state === 'triaged' && reviewFindings.triage !== null
    const inProgress = request?.state === 'requested' || request?.state === 'running'
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: triaged ? 'done' : inProgress ? 'waiting' : 'blocked',
      summary: triaged
        ? 'Review triage recorded'
        : inProgress
          ? 'Coordinator is triaging review findings'
          : 'Review-findings request needs attention',
      detail: triaged
        ? 'The exact disposition and its durable continuation records are shown in Current request. Triage does not approve a ReviewReport or satisfy a Gate.'
        : 'This request is bound to an exact ReviewReport; it is not preparing a WorkUnit plan. Its status and evidence are shown in Current request.',
    }
  } else if (typedRequest && (typedRequest.request.state !== 'triaged' || !plan?.materialization)) {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: typedRequest.failed
        ? 'blocked'
        : typedRequest.queued || typedRequest.running
          ? 'waiting'
          : 'done',
      summary: typedRequest.action.summary,
      detail: typedRequest.action.detail,
    }
  } else if (plan?.materialization) {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'done',
      summary:
        planExecutionAction === 'retry'
          ? 'Plan materialized; execution needs a retry'
          : 'Plan materialized',
      detail:
        planExecutionAction === 'retry'
          ? `${plural(plan.materialization.work_unit_ids.length, 'WorkUnit')} exist from the exact plan. Retry execution preparation to request normal Task dispatch; existing WorkUnits are reused.`
          : `${plural(plan.materialization.work_unit_ids.length, 'WorkUnit')} created from the exact approved plan. Normal Task dispatch decides what can start; Human-assigned work stays pending.`,
    }
  } else if (plan?.state === 'proposed') {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'current',
      summary: paused ? 'Plan ready; waiting for resume' : 'Plan ready for your review',
      detail: paused
        ? 'Resume the Task before approving and executing this exact plan. No WorkUnit has been created yet.'
        : 'Inspect the exact digest and proposed WorkUnits, then approve and execute or reject. Approval creates the WorkUnits and requests normal Task dispatch.',
    }
  } else if (plan?.state === 'approved') {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'current',
      summary: paused ? 'Approved; waiting for resume' : 'Approved; execution pending',
      detail: paused
        ? 'Forge will not execute the approved plan while the Task is paused.'
        : 'Execute the exact approved plan to create its WorkUnits and request normal Task dispatch.',
    }
  } else if (isTurnBudgetExhausted(coordination)) {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'blocked',
      summary: 'Preparation-turn limit reached',
      detail: `${coordination.turn_count} of ${coordination.max_turns} turns used. Continue through Advanced work or ask a Project owner to decide how to proceed.`,
    }
  } else if (request?.state === 'requested' || request?.state === 'running') {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'waiting',
      summary: 'Coordinator is preparing a plan',
      detail: 'One bounded read-only turn is admitted. No WorkUnit or worker exists yet.',
    }
  } else if (request?.state === 'failed' || request?.state === 'uncertain') {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'blocked',
      summary:
        request.state === 'uncertain' ? 'Provider outcome is uncertain' : 'Preparation failed',
      detail: request.failure_message
        ? request.failure_message
        : 'Inspect the recorded request; Forge does not retry an uncertain provider start automatically.',
    }
  } else if (coordination.can_request) {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'current',
      summary: 'Ready to prepare from the objective',
      detail: 'Describe the outcome; the saved Task team prepares an inspectable breakdown.',
    }
  } else {
    planStage = {
      id: 'plan',
      title: 'Plan',
      status: 'not_started',
      summary: 'No plan is recorded',
      detail:
        coordination.blockers[0] != null
          ? readableCoordinationCode(coordination.blockers[0].code)
          : 'Coordinate the objective or create WorkUnits manually.',
    }
  }

  const executionDispatchDetail = activeExecutionUnits.length
    ? `${plural(activeExecutionUnits.length, 'WorkUnit')} currently record an active Execution.`
    : coordination.dispatch.state === 'running'
      ? 'The dispatch intent is running, but no open WorkUnit currently records an active Execution. A running dispatcher is not evidence that an Agent is active.'
      : `${dispatchStateLabel(coordination.dispatch.state)}. No open WorkUnit records an active Execution.`

  let executionStage: JourneyStage
  if (workUnitsUnavailable) {
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: input.workUnitsState === 'error' ? 'blocked' : 'waiting',
      summary:
        input.workUnitsState === 'error' ? 'WorkUnits could not be loaded' : 'Loading WorkUnits…',
      detail:
        input.workUnitsState === 'error'
          ? 'Forge does not infer that work is missing. Retry the WorkUnit query before deciding that no work exists.'
          : 'Forge does not infer that work is missing while the WorkUnit projection is loading. Existing work may still be recorded.',
    }
  } else if (!currentUnits.length && !paused && !cancelled) {
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: planStage.status === 'done' ? 'waiting' : 'not_started',
      summary: workUnits.length ? 'No current WorkUnit exists' : 'No WorkUnit exists',
      detail: workUnits.length
        ? 'Cancelled WorkUnits remain in history. Approve and execute the current plan, or prepare a new plan, to create current work.'
        : 'A worker cannot start without an allocated WorkUnit and an eligible Actor. Approve and execute the prepared plan to create its WorkUnits.',
    }
  } else if (paused) {
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: 'blocked',
      summary: 'New work is paused',
      detail: `${plural(activeUnits.length, 'open WorkUnit')} remain; work already running may continue. Resume to admit new work.`,
    }
  } else if (cancelled) {
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: 'blocked',
      summary: 'Dispatch cancelled',
      detail: 'No new worker will start. Existing evidence remains in history.',
    }
  } else if (activeUnits.length && !openExecutionUnits.length) {
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: awaitingIntegrationUnits.length ? 'waiting' : 'done',
      summary: awaitingIntegrationUnits.length
        ? `${plural(awaitingIntegrationUnits.length, 'WorkUnit')} awaiting integration`
        : `${plural(completedUnits.length, 'WorkUnit')} complete`,
      detail: awaitingIntegrationUnits.length
        ? `${plural(completedUnits.length, 'WorkUnit')} are complete. ${plural(awaitingIntegrationUnits.length, 'WorkUnit')} require integration and have no successful integration yet; the integration path owns that transition.`
        : 'No non-review WorkUnit remains open. Formal review WorkUnits and their exact verdicts are tracked under Quality and correction.',
    }
  } else if (activeUnits.length) {
    const executionParts = [
      plural(activeUnits.length, 'open WorkUnit'),
      plural(activeExecutionUnits.length, 'active Execution'),
      ...(awaitingIntegrationUnits.length
        ? [plural(awaitingIntegrationUnits.length, 'awaiting integration', 'awaiting integration')]
        : []),
      `${completedUnits.length} complete`,
    ]
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: 'current',
      summary: executionParts.join(' · '),
      detail: `${executionDispatchDetail} ${dispatchStateLabel(coordination.dispatch.state)}. Agent work is admitted by the normal dispatcher; Human-assigned work stays pending for its person. Exact Actors and blockers are listed below.`,
    }
  } else if (awaitingIntegrationUnits.length) {
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: 'waiting',
      summary: `${plural(awaitingIntegrationUnits.length, 'WorkUnit')} awaiting integration`,
      detail: `${plural(completedUnits.length, 'WorkUnit')} are complete. ${plural(awaitingIntegrationUnits.length, 'WorkUnit')} require integration and have no successful integration yet; the integration path owns that transition.`,
    }
  } else {
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: 'done',
      summary: `${plural(completedUnits.length, 'WorkUnit')} complete`,
      detail: 'Technical completion is not by itself review approval or business acceptance.',
    }
  }

  const routeEscalation = escalatedQuality.find((item) => item.quality_route?.escalation)
    ?.quality_route.escalation
  const planReviewCheckpoints = plan?.materialization ? (plan.review_checkpoints ?? []) : []
  const rangeCheckpoints = input.reviewCheckpoints ?? []
  const rangeCheckpointState = input.reviewCheckpointsState
  const rangeCoverage = input.reviewCoverage ?? []
  const rangeCoverageState = input.reviewCoverageState
  const hasRangeReview = planReviewCheckpoints.length > 0 || rangeCheckpoints.length > 0
  const reviewedRangeCheckpoints = rangeCheckpoints.filter(
    (checkpoint) => checkpoint.state === 'reviewed',
  )
  const blockedRangeCheckpoint = rangeCheckpoints.find(
    (checkpoint) => checkpoint.state === 'blocked',
  )
  const activeRangeCheckpoint = rangeCheckpoints.find((checkpoint) =>
    ['queued', 'pending', 'in_review'].includes(checkpoint.state),
  )
  const failingRangeCoverage = rangeCoverage.find((repository) =>
    ['blocked', 'findings_open', 'history_rewritten'].includes(repository.status),
  )
  const activeRangeCoverage = rangeCoverage.find((repository) =>
    ['in_review', 'partial', 'uncovered'].includes(repository.status),
  )
  const completeRangeCoverage =
    rangeCoverage.length > 0 &&
    rangeCoverage.every((repository) =>
      ['satisfied', 'unchanged', 'not_required'].includes(repository.status),
    )
  const rangeCoverageSummary = rangeCoverage
    .map(
      (repository) =>
        `${repository.repo_id}: ${repository.status.replaceAll('_', ' ')}${repository.reason_code ? ` (${repository.reason_code})` : ''}`,
    )
    .join('; ')
  const rangeCheckpointSummary = `Range checkpoints: ${rangeCheckpoints.length} recorded, ${reviewedRangeCheckpoints.length} reviewed${planReviewCheckpoints.length ? `, ${planReviewCheckpoints.length} planned` : ''}.`
  const rangeStateUnavailable = rangeCheckpointState !== 'loaded' || rangeCoverageState !== 'loaded'
  const rangeReviewerRoles = coordination.team.filter((role) =>
    role.capabilities.includes('formal_review'),
  )
  const activeRangeReviewMembers = rangeReviewerRoles.flatMap((role) =>
    role.members.filter((member) => member.status === 'active'),
  )
  const rangeReviewerContext = rangeReviewerRoles.length
    ? `Range reviewer role${rangeReviewerRoles.length === 1 ? '' : 's'}: ${rangeReviewerRoles
        .map(coordinationRoleLabel)
        .join(
          ', ',
        )} (${activeRangeReviewMembers.length} active member${activeRangeReviewMembers.length === 1 ? '' : 's'}).`
    : 'No formal-review role is currently configured on the Task team.'
  const rangeCheckpointKeys = planReviewCheckpoints.map((checkpoint) => checkpoint.key)
  const rangeCheckpointContext = rangeCheckpointKeys.length
    ? ` Checkpoints: ${rangeCheckpointKeys.slice(0, 3).join(', ')}${rangeCheckpointKeys.length > 3 ? `, +${rangeCheckpointKeys.length - 3} more` : ''}.`
    : ''
  const rangePlanContext = planReviewCheckpoints.length
    ? `The materialized plan defines ${plural(planReviewCheckpoints.length, 'range checkpoint')}.${rangeCheckpointContext}`
    : 'The Task records range-review checkpoints.'

  let qualityStage: JourneyStage
  if (escalatedToHuman) {
    qualityStage = {
      id: 'quality',
      title: 'Quality and correction',
      status: 'blocked',
      summary: routeEscalation ? 'Quality route escalated to a human' : 'Escalated to a human',
      detail: routeEscalation
        ? routeEscalation.reason
        : reviewFindings?.escalatedToHuman
          ? reviewFindings.action.detail
          : escalatedQuality.length > 0
            ? `${plural(escalatedQuality.length, 'quality request')} needs a decision before another automatic route is applied.`
            : 'An intervention recorded that a human decision is required.',
    }
  } else if (hasRangeReview && !currentReviewLines.length) {
    const blockedRangeDetail = [
      blockedRangeCheckpoint
        ? `Checkpoint ${blockedRangeCheckpoint.id} for repository ${blockedRangeCheckpoint.repo_id} is blocked${blockedRangeCheckpoint.blocked_code ? ` (${blockedRangeCheckpoint.blocked_code})` : ''}.`
        : '',
      failingRangeCoverage
        ? `Repository ${failingRangeCoverage.repo_id} coverage is ${failingRangeCoverage.status.replaceAll('_', ' ')}${failingRangeCoverage.reason_code ? ` (${failingRangeCoverage.reason_code})` : ''}.`
        : '',
    ]
      .filter(Boolean)
      .join(' ')
    if (blockedRangeCheckpoint || failingRangeCoverage) {
      qualityStage = {
        id: 'quality',
        title: 'Quality and correction',
        status: 'blocked',
        summary: 'Range review needs attention',
        detail: `${blockedRangeDetail} ${rangePlanContext} ${rangeCheckpointSummary} ${rangeReviewerContext} A pass is not inferred from WorkUnit completion or Task Done; resolve the failed or rework condition before expecting quality completion.`,
      }
    } else if (rangeStateUnavailable) {
      qualityStage = {
        id: 'quality',
        title: 'Quality and correction',
        status: 'waiting',
        summary: 'Automatic range review is pending',
        detail: `${rangePlanContext} ${rangeCheckpointSummary} ${rangeReviewerContext} Forge is waiting for the exact integrated commit range; the automatic independent checkpoint review will start from that durable range. Durable checkpoint or coverage state is still loading or unavailable, so no pass is inferred.`,
      }
    } else if (activeRangeCheckpoint) {
      const inReview = activeRangeCheckpoint.state === 'in_review'
      qualityStage = {
        id: 'quality',
        title: 'Quality and correction',
        status: inReview ? 'current' : 'waiting',
        summary: inReview
          ? 'Range checkpoint review is in progress'
          : 'Range checkpoint review is queued',
        detail: `Checkpoint ${activeRangeCheckpoint.id} for repository ${activeRangeCheckpoint.repo_id} is ${activeRangeCheckpoint.state.replaceAll('_', ' ')}. ${rangePlanContext} ${rangeCheckpointSummary} ${rangeReviewerContext}`,
      }
    } else if (activeRangeCoverage) {
      const inReview = activeRangeCoverage.status === 'in_review'
      qualityStage = {
        id: 'quality',
        title: 'Quality and correction',
        status: inReview ? 'current' : 'waiting',
        summary: inReview
          ? 'Range review is in progress'
          : 'Waiting for the next integrated range checkpoint',
        detail: `Repository ${activeRangeCoverage.repo_id} coverage is ${activeRangeCoverage.status.replaceAll('_', ' ')}${activeRangeCoverage.reason_code ? ` (${activeRangeCoverage.reason_code})` : ''}. ${rangePlanContext} ${rangeCheckpointSummary} ${rangeReviewerContext}`,
      }
    } else if (completeRangeCoverage) {
      qualityStage = {
        id: 'quality',
        title: 'Quality and correction',
        status: 'done',
        summary: 'Range review passed',
        detail: `Durable range coverage is complete (${rangeCoverageSummary}). ${rangeCheckpointSummary} ${rangeReviewerContext}${done ? ' The Task lifecycle is also done.' : ' Future planned checkpoint boundaries will run only when their work is integrated.'}`,
      }
    } else {
      qualityStage = {
        id: 'quality',
        title: 'Quality and correction',
        status: 'waiting',
        summary: 'Automatic range review is pending',
        detail: `${rangePlanContext} ${rangeCheckpointSummary} ${rangeReviewerContext} Forge is waiting for the exact integrated commit range; the automatic independent checkpoint review will start from that durable range. No additional manual reviewer subject is required.${rangeCoverageSummary ? ` Current coverage: ${rangeCoverageSummary}.` : ' No durable checkpoint or coverage row is recorded yet.'}`,
      }
    }
  } else if (reviewFindings?.findingProgress.length) {
    const blockingFindings = reviewFindings.findingProgress.filter((progress) => progress.blocking)
    const activeCorrection = reviewFindings.correctionWorkUnits.some(
      (unit) => unit.status === 'open' && unit.readiness.active_execution_ids.length > 0,
    )
    const heldCount = reviewFindings.heldFindings.length
    const actionableCount = reviewFindings.actionableHumanFindings.length
    const findingStatus = [
      blockingFindings.length
        ? `${plural(blockingFindings.length, 'open P0/P1 finding')} block review coverage and dependent work.`
        : '',
      heldCount
        ? `${plural(heldCount, 'Human-routed finding')} held open by recorded decisions.`
        : '',
      actionableCount
        ? `${plural(actionableCount, 'Human-routed finding')} still need a decision.`
        : '',
    ]
      .filter(Boolean)
      .join(' ')
    qualityStage = {
      id: 'quality',
      title: 'Quality and correction',
      status: blockingFindings.length ? 'blocked' : 'current',
      summary: activeCorrection
        ? 'Local correction is running; open findings remain'
        : blockingFindings.length
          ? 'Open P0/P1 findings block review coverage'
          : 'Open review findings remain',
      detail: `${findingStatus} ${rangeCheckpointSummary} ${rangeReviewerContext} A correction or open finding is not a review PASS, and held findings are not resolved.`,
    }
  } else if (workUnitsUnavailable && !currentReviewLines.length) {
    qualityStage = {
      id: 'quality',
      title: 'Quality and correction',
      status: input.workUnitsState === 'error' ? 'blocked' : 'waiting',
      summary:
        input.workUnitsState === 'error'
          ? 'Review state waits for WorkUnits'
          : 'Loading WorkUnits for review state…',
      detail:
        'Forge does not infer that there is nothing to review while the WorkUnit projection is loading or unavailable. Retry the exact WorkUnit query before expecting review progress.',
    }
  } else if (!currentUnits.length && !currentReviewLines.length) {
    qualityStage = {
      id: 'quality',
      title: 'Quality and correction',
      status: 'not_started',
      summary: 'Nothing to review yet',
      detail: 'Formal review attaches to an exact WorkUnit result.',
    }
  } else if (openReview.length) {
    qualityStage = {
      id: 'quality',
      title: 'Quality and correction',
      status: 'current',
      summary:
        maxRevision > 1
          ? `Review revision ${String(maxRevision)} is open`
          : 'Review or correction is open',
      detail:
        openReview.length === currentReviewLines.length
          ? 'An exact result is waiting for an independent reviewer or a correction.'
          : `${plural(openReview.length, 'review line')} still need a passing independent review.`,
    }
  } else if (currentReviewLines.length) {
    qualityStage = {
      id: 'quality',
      title: 'Quality and correction',
      status: 'done',
      summary: 'Independent review passed',
      detail:
        maxRevision > 1
          ? `The current result passed after ${String(maxRevision)} review revisions.`
          : 'The current exact result has a passing ReviewReport.',
    }
  } else {
    qualityStage = {
      id: 'quality',
      title: 'Quality and correction',
      status: 'waiting',
      summary: 'No review line is recorded',
      detail: 'Create an exact reviewer subject before formal review can run.',
    }
  }

  const integrationProblem = coordination.blockers.find((blocker) =>
    ['integration.conflict', 'integration.failed', 'integration.rejected'].includes(blocker.code),
  )
  const integrationStatus = coordination.blockers.find((blocker) =>
    ['integration.running', 'integration.pending'].includes(blocker.code),
  )

  let deliveryStage: JourneyStage
  if (done) {
    deliveryStage = {
      id: 'delivery',
      title: 'Delivery',
      status: 'done',
      summary: 'Task done',
      detail: 'The aggregate TaskLifecycle is done. Results and evidence remain available.',
    }
  } else if (cancelled) {
    deliveryStage = {
      id: 'delivery',
      title: 'Delivery',
      status: 'blocked',
      summary: 'Task cancelled',
      detail: 'No delivery will be admitted from this Task.',
    }
  } else if (task.lifecycle.state === 'ready_to_merge') {
    deliveryStage = {
      id: 'delivery',
      title: 'Delivery',
      status: 'current',
      summary: 'Ready for integration',
      detail:
        'The current TaskLifecycle is ready_to_merge. Admit the exact integration operation through the existing delivery controls.',
    }
  } else if (integrationProblem) {
    deliveryStage = {
      id: 'delivery',
      title: 'Delivery',
      status: 'blocked',
      summary: 'WorkUnit integration needs attention',
      detail: integrationProblem.message,
    }
  } else if (integrationStatus || awaitingIntegrationUnits.length) {
    deliveryStage = {
      id: 'delivery',
      title: 'Delivery',
      status: 'waiting',
      summary:
        integrationStatus?.code === 'integration.running'
          ? 'WorkUnit integration is running'
          : 'Waiting for WorkUnit integration',
      detail:
        integrationStatus?.message ??
        `${plural(awaitingIntegrationUnits.length, 'completed WorkUnit')} require integration and have no successful integration yet.`,
    }
  } else if (workUnitsUnavailable && !gates.length) {
    deliveryStage = {
      id: 'delivery',
      title: 'Delivery',
      status: 'waiting',
      summary: 'Delivery state waits for WorkUnits',
      detail:
        'Forge does not infer missing work, completed work, or delivery readiness while the WorkUnit projection is loading or unavailable.',
    }
  } else if (gates.length) {
    deliveryStage = {
      id: 'delivery',
      title: 'Delivery',
      status: 'waiting',
      summary: `${plural(gates.length, 'Gate')} recorded`,
      detail:
        'A Gate evaluates exact immutable inputs; it does not run tests, review code, or merge.',
    }
  } else {
    deliveryStage = {
      id: 'delivery',
      title: 'Delivery',
      status: 'not_started',
      summary: 'Not ready for delivery',
      detail:
        'Delivery follows the exact passing review and Gate inputs. The current Task lifecycle remains visible below.',
    }
  }

  const blockerDetails = [
    ...coordination.blockers.map((blocker) => ({
      summary: conciseCoordinationBlocker(blocker.code, blocker.message),
      detail: blocker.message?.trim() || null,
    })),
    ...(reviewFindings?.blockers ?? []).map((blocker) => ({
      summary: conciseBlockerText(blocker),
      detail: blocker,
    })),
    ...(paused
      ? [{ summary: 'Task dispatch is paused; new work waits for resume.', detail: null }]
      : []),
    ...(!lifecycleOverridesCoordination && escalatedQuality.length
      ? [
          {
            summary: routeEscalation
              ? conciseBlockerText(routeEscalation.reason)
              : `${plural(escalatedQuality.length, 'quality request')} escalated to a human.`,
            detail: routeEscalation?.reason ?? null,
          },
        ]
      : []),
  ]
  const uniqueBlockerDetails = [
    ...new Map(
      blockerDetails.map((blocker) => [`${blocker.summary}:${blocker.detail ?? ''}`, blocker]),
    ).values(),
  ]
  const blockers = [
    ...coordination.blockers.map((blocker) =>
      readableCoordinationCode(blocker.code, blocker.message),
    ),
    ...(reviewFindings?.blockers ?? []),
    ...(paused ? ['The Task dispatch is paused.'] : []),
    ...(!lifecycleOverridesCoordination && escalatedQuality.length
      ? [
          routeEscalation
            ? `Quality route escalated: ${routeEscalation.reason}`
            : `${plural(escalatedQuality.length, 'quality request')} escalated to a human.`,
        ]
      : []),
  ]
  const uniqueBlockers = [...new Set(blockers)]
  const failedHumanContinuation = coordination.blockers.some(
    (blocker) =>
      ['coordination.human_continuation_failed', 'coordination.failure_retry_exhausted'].includes(
        blocker.code,
      ) || blocker.code.startsWith('review.report_repair.'),
  )
  const humanEscalation =
    !failedHumanContinuation && escalatedToHuman
      ? activeActors.length && reviewFindings?.escalatedToHuman
        ? {
            nextOwner: reviewFindings.action.owner,
            nextSummary: reviewFindings.action.summary,
            nextDetail: reviewFindings.action.detail,
          }
        : activeActors.length
          ? {
              nextOwner: 'Team and a Human',
              nextSummary: 'Existing work is still running while a Human decision is open.',
              nextDetail:
                'Running Executions may finish, but new automatic work waits for the recorded Human decision. Exact worker references are listed below and in Work.',
            }
          : {
              nextOwner: 'You',
              nextSummary: 'A quality decision needs a human.',
              nextDetail:
                'Review the escalated quality request below. Forge will not apply another automatic route while it is escalated.',
            }
      : done
        ? {
            nextOwner: 'Nobody',
            nextSummary: 'The Task is done.',
            nextDetail:
              'No further action is required. Results, review evidence, and Gate facts remain available.',
          }
        : null

  return {
    stages: [objective, planStage, executionStage, qualityStage, deliveryStage],
    nextOwner: humanEscalation?.nextOwner ?? next.owner,
    nextSummary: humanEscalation?.nextSummary ?? next.summary,
    nextDetail: humanEscalation?.nextDetail ?? next.detail,
    nextTone: escalatedToHuman ? 'blocked' : next.tone,
    escalatedToHuman,
    blockers: uniqueBlockers,
    blockerDetails: uniqueBlockerDetails,
    activeActors,
  }
}
