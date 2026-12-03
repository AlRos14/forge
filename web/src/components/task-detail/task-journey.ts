import type {
  GateResponse,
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
  derivePlanExecutionAction,
  dispatchStateLabel,
  deriveCoordinationNextAction,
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
  gates: GateResponse[]
  qualityRequests: TaskQualityRequestResponse[]
  interventions: TaskInterventionResponse[]
  reviewAutomationIntents?: TaskReworkAutomationIntentResponse[]
  reviewAutomationIntentsState?: ReviewFindingsDataState
  workUnitsState?: ReviewFindingsDataState
}

export type JourneyProjection = {
  stages: JourneyStage[]
  nextOwner: string
  nextSummary: string
  nextDetail: string
  escalatedToHuman: boolean
  blockers: string[]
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
  const currentUnits = workUnits.filter((unit) => unit.status !== 'cancelled')
  const cancelledUnitIds = new Set(
    workUnits.filter((unit) => unit.status === 'cancelled').map((unit) => unit.id),
  )
  const currentReviewLines = reviewLines.filter(
    (line) => !cancelledUnitIds.has(line.current_work_unit_id),
  )
  const activeUnits = workUnits.filter((unit) => unit.status === 'open')
  const completedUnits = workUnits.filter((unit) => unit.status === 'completed')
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
  })
  const next = deriveCoordinationNextAction(coordination, request, plan, {
    automationIntents: reviewAutomationIntents,
    automationIntentsState: input.reviewAutomationIntentsState,
    workUnits,
    workUnitsState: input.workUnitsState,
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
      activeUnits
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

  let executionStage: JourneyStage
  if (!currentUnits.length && !paused && !cancelled) {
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
      status: 'done',
      summary: `${plural(completedUnits.length, 'WorkUnit')} complete`,
      detail:
        'No non-review WorkUnit remains open. Formal review WorkUnits and their exact verdicts are tracked under Quality and correction.',
    }
  } else if (activeUnits.length) {
    executionStage = {
      id: 'execution',
      title: 'Execution',
      status: 'current',
      summary: `${plural(activeUnits.length, 'open WorkUnit')} · ${completedUnits.length} complete`,
      detail: `${dispatchStateLabel(coordination.dispatch.state)}. Agent work is admitted by the normal dispatcher; Human-assigned work stays pending for its person. Exact Actors and blockers are listed below.`,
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

  const blockers = [
    ...coordination.blockers.map((blocker) => readableCoordinationCode(blocker.code)),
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
  const humanEscalation = escalatedToHuman
    ? {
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
    escalatedToHuman,
    blockers: uniqueBlockers,
    activeActors,
  }
}
