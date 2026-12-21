import { AcceptanceEditor } from './acceptance-panel'
import { type CheckDraft, buildEnvelope, draftState, readPins } from './acceptance-checks'
import { useProgressText } from '@/components/work-progress'
import { isPriorRangeQuestion } from './human-decision-summary'
import { isCorrectionBudgetFailure, openTaskControl } from './saved-triage-recovery-panel'
import { useEffect, useMemo, useState, type FormEvent, type ReactNode } from 'react'
import { Link } from '@tanstack/react-router'
import { toast } from 'sonner'
import { useAuthStore } from '@/stores/auth'
import {
  useAgentAvailability,
  useAuthorizeTaskCoordination,
  useCreateTaskIntervention,
  useExecuteTaskCoordinationPlan,
  useRequestTaskCoordinationTurn,
  useTaskCoordinationPlanQuery,
  useTaskCoordinationQuery,
  useProjectValidationChecksQuery,
  useTaskCoordinationRequestQuery,
  useTaskHumanDecisionsQuery,
  useTaskReviewFindingsQuery,
  useTaskReworkAutomationQuery,
  useTaskWorkUnitsQuery,
} from '@/api/hooks'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { CollapsibleSection } from '@/components/ui/collapsible-section'
import { CopyReferenceButton } from '@/components/ui/copy-reference-button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { ActorIdentity, resolveActorIdentity } from '@/features/task-roles/ActorIdentity'
import { getApiErrorMessage } from '@/lib/api-error'
import type {
  AgentResponse,
  DaemonResponse,
  ProjectMemberResponse,
  Task,
  TaskCoordinationMode,
  TaskCoordinationOverviewResponse,
  TaskCoordinationPlanResponse,
  TaskCoordinationRequestResponse,
} from '@/types/generated'
import {
  canEditTaskCoordinationAuthorization,
  conciseCoordinationBlocker,
  coordinationRequestKindLabel,
  coordinationRoleLabel,
  deriveCoordinationNextAction,
  derivePlanExecutionAction,
  deriveTypedCoordinationProjection,
  dispatchStateLabel,
  isProjectBatchScopedCoordination,
  isTurnBudgetExhausted,
  isTypedCoordinationRequest,
  planExecutionGuideLabel,
} from './task-coordination-status'
import { deriveReviewFindingsProjection } from './task-review-triage'
import { TaskInterventionsPanel } from './task-interventions-panel'
import { TaskAutonomyLimitsPanel } from './task-autonomy-limits'
import { TaskQualityRequestsPanel } from './task-quality-requests-panel'
import { TaskPrActionsPanel } from './task-pr-actions-panel'
import { TaskPrFeedbackPanel } from './task-pr-feedback-panel'
import { TaskCoordinationProfileGrants } from './task-coordination-profile-grants'
import { TaskValidationPanel } from './task-validation-panel'

type CoordinatorChoice = {
  role: TaskCoordinationOverviewResponse['team'][number]
  member: TaskCoordinationOverviewResponse['team'][number]['members'][number]
  value: string
  label: string
}

const modeOptions: Array<{
  value: Exclude<TaskCoordinationMode, 'manual'>
  title: string
  description: string
}> = [
  {
    value: 'proposal',
    title: 'Prepare a plan',
    description:
      'Forge prepares a read-only plan for review. No WorkUnits are created until you explicitly approve and execute it.',
  },
  {
    value: 'prepare_and_execute',
    title: 'Prepare and execute',
    description:
      'Forge prepares the plan and may execute it within the saved limits. Plans outside those limits return for explicit Human approval and execution.',
  },
]

const requestStateLabels: Record<TaskCoordinationRequestResponse['state'], string> = {
  requested: 'Request recorded',
  running: 'Preparing a plan',
  triaged: 'Findings triaged',
  plan_ready: 'Plan is ready',
  awaiting_approval: 'Waiting for approval',
  materialized: 'Work items materialized',
  failed: 'Preparation failed',
  cancelled: 'Request cancelled',
  uncertain: 'Provider outcome is uncertain',
}

const planStateLabels: Record<TaskCoordinationPlanResponse['state'], string> = {
  proposed: 'Proposal',
  approved: 'Approved',
  rejected: 'Rejected',
  superseded: 'Superseded',
  materialized: 'Materialized',
}

function newIdempotencyKey() {
  return crypto.randomUUID()
}

function roleLabel(role: TaskCoordinationOverviewResponse['team'][number]) {
  return coordinationRoleLabel(role)
}

const nextActionToneClass: Record<ReturnType<typeof deriveCoordinationNextAction>['tone'], string> =
  {
    action: 'border-primary/40 bg-primary/5',
    wait: 'border-border-subtle bg-muted/20',
    blocked:
      'border-amber-400/60 bg-amber-50 text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100',
    done: 'border-emerald-700/30 bg-emerald-50 text-emerald-950 dark:border-emerald-400/30 dark:bg-emerald-950/20 dark:text-emerald-100',
    info: 'border-border-subtle bg-muted/20',
  }

function shortDigest(value: string) {
  return value.length > 16 ? `${value.slice(0, 12)}…${value.slice(-4)}` : value
}

function AdvancedOrInline({
  advanced,
  addressable = false,
  title,
  children,
}: {
  advanced: boolean
  addressable?: boolean
  title: string
  children: ReactNode
}) {
  if (!advanced) return <>{children}</>
  // openTaskControl walks parent details to reveal the exact control.
  if (addressable)
    return (
      <details className="space-y-3 border-t pt-3">
        <summary className="cursor-pointer text-xs font-semibold uppercase tracking-wide text-muted-foreground">
          {title}
        </summary>
        {children}
      </details>
    )
  return (
    <CollapsibleSection title={title} className="border-t pt-3">
      {children}
    </CollapsibleSection>
  )
}

function getCoordinatorChoices(
  overview: TaskCoordinationOverviewResponse,
  agents: AgentResponse[],
  daemons: DaemonResponse[],
  members: ProjectMemberResponse[],
): CoordinatorChoice[] {
  return overview.team.flatMap((role) => {
    if (!role.capabilities.includes('orchestration')) return []
    return role.members.flatMap((member) => {
      if (
        member.status !== 'active' ||
        member.actor_ref.kind !== 'agent' ||
        member.harness?.toLowerCase() !== 'codex'
      ) {
        return []
      }
      const identity = resolveActorIdentity(member.actor_ref, agents, members, daemons)
      return [
        {
          role,
          member,
          value: `${role.id}:${member.actor_ref.kind}:${member.actor_ref.id}`,
          label: `${identity.name} · ${identity.context} · ${roleLabel(role)}`,
        },
      ]
    })
  })
}

export function TaskCoordinationPanel({
  task,
  agents,
  members,
  daemons,
  onOpenAdvancedWork,
  showAutonomyLimits = true,
}: {
  task: Task
  agents: AgentResponse[]
  members: ProjectMemberResponse[]
  daemons: DaemonResponse[]
  onOpenAdvancedWork: () => void
  showAutonomyLimits?: boolean
}) {
  const user = useAuthStore((state) => state.user)
  const canManageLimits = members.some(
    (member) => member.user_id === user?.id && ['owner', 'admin'].includes(member.role),
  )
  const query = useTaskCoordinationQuery(task.id)
  const overview = query.data
  const label = useProgressText()
  const [checkDraft, setCheckDraft] = useState<CheckDraft>()
  const canEditChecks = Boolean(
    canManageLimits && task.repo_id && overview && canEditTaskCoordinationAuthorization(overview),
  )
  const catalog = useProjectValidationChecksQuery(canEditChecks ? task.project_id : '', 'active')
  const checks = overview
    ? draftState(task, overview, catalog.isError ? undefined : catalog.data?.items, checkDraft)
    : null
  const restricted = Boolean(
    overview && readPins(overview.envelope)?.some((p) => p.definition_id) && !canManageLimits,
  )
  const preventSave =
    !checks ||
    restricted ||
    checks.unreadable ||
    checks.conflict ||
    (checks.dirty && !canEditChecks) ||
    (canEditChecks && checks.invalid)
  const latestRequestIsTyped = isTypedCoordinationRequest(overview?.latest_request)
  const planQuery = useTaskCoordinationPlanQuery(
    task.id,
    overview?.latest_plan?.artifact_id ?? null,
  )
  const overviewPlan = overview?.latest_plan ?? null
  const plan = useMemo(() => {
    if (!overviewPlan) return planQuery.data ?? null
    if (!planQuery.data || planQuery.data.artifact_id !== overviewPlan.artifact_id) {
      return overviewPlan
    }
    return planQuery.data.version >= overviewPlan.version ? planQuery.data : overviewPlan
  }, [overviewPlan, planQuery.data])
  const requestId = latestRequestIsTyped
    ? (overview?.latest_request?.id ?? null)
    : (plan?.request_id ?? overview?.latest_request?.id ?? null)
  const requestQuery = useTaskCoordinationRequestQuery(task.id, requestId)
  const planRequestQuery = useTaskCoordinationRequestQuery(task.id, plan?.request_id ?? null)
  const request = useMemo(() => {
    const overviewRequest = overview?.latest_request ?? null
    if (requestQuery.data) {
      if (!overviewRequest || requestQuery.data.id !== overviewRequest.id) {
        return requestQuery.data
      }
      return requestQuery.data.version >= overviewRequest.version
        ? requestQuery.data
        : overviewRequest
    }
    if (
      overviewRequest &&
      (latestRequestIsTyped || !plan || overviewRequest.id === plan.request_id)
    ) {
      return overviewRequest
    }
    return null
  }, [latestRequestIsTyped, overview?.latest_request, plan, requestQuery.data])
  const planRequest = useMemo(() => {
    const overviewRequest = overview?.latest_request ?? null
    if (planRequestQuery.data) {
      if (!overviewRequest || planRequestQuery.data.id !== overviewRequest.id) {
        return planRequestQuery.data
      }
      return planRequestQuery.data.version >= overviewRequest.version
        ? planRequestQuery.data
        : overviewRequest
    }
    if (overviewRequest && plan && overviewRequest.id === plan.request_id) {
      return overviewRequest
    }
    return null
  }, [overview?.latest_request, plan, planRequestQuery.data])
  const workUnitsQuery = useTaskWorkUnitsQuery(task.id)
  const reworkAutomationQuery = useTaskReworkAutomationQuery(task.id)
  const reviewFindingsQuery = useTaskReviewFindingsQuery(task.id)
  const humanDecisionsQuery = useTaskHumanDecisionsQuery(task.id)
  const automationIntentsState = reworkAutomationQuery.isError
    ? 'error'
    : reworkAutomationQuery.data === undefined
      ? 'loading'
      : 'loaded'
  const workUnitsState = workUnitsQuery.isError
    ? 'error'
    : workUnitsQuery.data === undefined
      ? 'loading'
      : 'loaded'
  const reviewFindingsState = reviewFindingsQuery.isError
    ? 'error'
    : reviewFindingsQuery.data === undefined
      ? 'loading'
      : 'loaded'
  const humanDecisionsState = humanDecisionsQuery.isError
    ? 'error'
    : humanDecisionsQuery.data === undefined
      ? 'loading'
      : 'loaded'
  const reviewFindingItems = reviewFindingsQuery.data?.items ?? []
  const humanDecisions = (humanDecisionsQuery.data?.items ?? []).filter(
    (item) => !isPriorRangeQuestion(item, overview?.authorization_version),
  )
  const authorize = useAuthorizeTaskCoordination()
  const requestTurn = useRequestTaskCoordinationTurn()
  const createIntervention = useCreateTaskIntervention()
  const execute = useExecuteTaskCoordinationPlan()
  const planExecutionAction = overview
    ? derivePlanExecutionAction(overview, plan, workUnitsQuery.data ?? [], workUnitsState)
    : null
  const planExecutionPaused = overview?.dispatch.state === 'paused'
  const planAuthorizationChanged = Boolean(
    overview && plan && plan.authorization_version !== overview.authorization_version,
  )
  const materializedUnits = useMemo(() => {
    if (!plan?.materialization) return []
    const ids = new Set(plan.materialization.work_unit_ids)
    return (workUnitsQuery.data ?? []).filter((unit) => ids.has(unit.id))
  }, [plan?.materialization, workUnitsQuery.data])
  const materializedOnlyCancelled =
    workUnitsState === 'loaded' &&
    materializedUnits.length > 0 &&
    materializedUnits.every((unit) => unit.status === 'cancelled')
  const materializedOpenUnits = materializedUnits.filter((unit) => unit.status === 'open')
  const materializedOnlyHuman =
    workUnitsState === 'loaded' &&
    materializedOpenUnits.length > 0 &&
    materializedOpenUnits.every((unit) => unit.assigned_actor?.kind === 'human')
  const choices = useMemo(
    () => (overview ? getCoordinatorChoices(overview, agents, daemons, members) : []),
    [agents, daemons, members, overview],
  )
  const currentCoordinatorValue = overview?.coordinator
    ? `${overview.coordinator.task_role_id}:${overview.coordinator.actor_ref.kind}:${overview.coordinator.actor_ref.id}`
    : ''
  const [mode, setMode] = useState<Exclude<TaskCoordinationMode, 'manual'>>('prepare_and_execute')
  const [coordinatorKey, setCoordinatorKey] = useState('')
  const [objective, setObjective] = useState(task.title)
  const [constraints, setConstraints] = useState('')
  const [acceptanceCriteria, setAcceptanceCriteria] = useState('')
  const [context, setContext] = useState(task.description ?? '')
  const [decisionRationale, setDecisionRationale] = useState('')
  const [materializationOutcome, setMaterializationOutcome] = useState<{
    launch_intent_accepted: boolean
    launch_blockers: string[]
  } | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [revokeOpen, setRevokeOpen] = useState(false)
  const [revokeReason, setRevokeReason] = useState('')

  useEffect(() => {
    setObjective(task.title)
    setContext(task.description ?? '')
  }, [task.description, task.id, task.title])

  useEffect(() => {
    setMaterializationOutcome(null)
  }, [plan?.artifact_id])

  useEffect(() => {
    if (!choices.length) {
      if (coordinatorKey) setCoordinatorKey('')
      return
    }
    if (!coordinatorKey || !choices.some((choice) => choice.value === coordinatorKey)) {
      const current = choices.find((choice) => choice.value === currentCoordinatorValue)
      setCoordinatorKey(current?.value ?? choices[0]?.value ?? '')
    }
  }, [choices, coordinatorKey, currentCoordinatorValue])

  const authorizedMode = overview?.mode
  useEffect(() => {
    if (authorizedMode && authorizedMode !== 'manual') setMode(authorizedMode)
  }, [authorizedMode])

  const selectedCoordinator = choices.find((choice) => choice.value === coordinatorKey)
  const displayedCoordinatorAgent =
    overview?.can_authorize && selectedCoordinator
      ? selectedCoordinator.member
      : (overview?.coordinator ?? null)
  const coordinatorAgentId =
    displayedCoordinatorAgent?.actor_ref.kind === 'agent'
      ? displayedCoordinatorAgent.actor_ref.id
      : null
  const coordinatorAvailability = useAgentAvailability(coordinatorAgentId)
  const supportedCoordinator = displayedCoordinatorAgent?.harness?.toLowerCase() === 'codex'
  const coordinatorAvailable = Boolean(
    supportedCoordinator && coordinatorAvailability.data?.available,
  )
  const plannedModeIsAuthorized = Boolean(
    overview && overview.mode !== 'manual' && !overview.revoked_at,
  )
  const turnBudgetExhausted = overview ? isTurnBudgetExhausted(overview) : false
  const batchScopedCoordination = overview ? isProjectBatchScopedCoordination(overview) : false
  const canEditCoordinationAuthorization = overview
    ? canEditTaskCoordinationAuthorization(overview)
    : false
  const batchOwnsActiveAuthorization = Boolean(
    overview?.project_plan_batch_scope &&
    ['running', 'paused'].includes(overview.project_plan_batch_scope.batch_state),
  )
  const coordinatorRole = overview?.team.find(
    (role) => role.id === overview.coordinator?.task_role_id,
  )
  const derivedNextAction = overview
    ? deriveCoordinationNextAction(overview, request, plan, {
        automationIntents: reworkAutomationQuery.data?.items ?? [],
        automationIntentsState,
        workUnits: workUnitsQuery.data ?? [],
        workUnitsState,
        reviewFindings: reviewFindingItems,
        reviewFindingsState,
        humanDecisions,
        humanDecisionsState,
      })
    : null
  const reviewFindingsProjection = overview
    ? deriveReviewFindingsProjection({
        overview,
        request,
        automationIntents: reworkAutomationQuery.data?.items ?? [],
        automationIntentsState,
        workUnits: workUnitsQuery.data ?? [],
        workUnitsState,
        reviewFindings: reviewFindingItems,
        reviewFindingsState,
        humanDecisions,
        humanDecisionsState,
      })
    : null
  const typedRequestProjection = overview
    ? deriveTypedCoordinationProjection(overview, request)
    : null
  const authorizationStale = Boolean(
    overview?.blockers.some((blocker) => blocker.code === 'coordination.authorization_stale'),
  )
  const advancedFlowExists = Boolean(overview && (plan || latestRequestIsTyped))
  const authorizationNeedsAttention = Boolean(overview?.revoked_at || authorizationStale)
  const preparePlanAvailable = Boolean(
    overview &&
    (overview.can_request || (overview.can_authorize && selectedCoordinator)) &&
    !batchScopedCoordination &&
    !turnBudgetExhausted &&
    coordinatorAvailable,
  )
  const baseNextAction =
    overview?.mode === 'manual' &&
    canEditCoordinationAuthorization &&
    !batchScopedCoordination &&
    selectedCoordinator
      ? {
          kind: 'request' as const,
          tone: 'action' as const,
          owner: 'You',
          summary: 'Ready to start with the selected coordinator.',
          detail:
            'Start authorizes the selected mode for this Task. The coordinator prepares the WorkUnits and the team can proceed within the saved boundaries.',
        }
      : derivedNextAction
  const nextAction = baseNextAction
    ? baseNextAction.kind === 'request' && coordinatorAvailability.isLoading
      ? {
          ...baseNextAction,
          summary: 'Checking the current coordinator Agent and host.',
          detail:
            'Forge checks availability again before admitting a read-only turn. No request has been sent.',
          tone: 'wait' as const,
          kind: 'wait' as const,
        }
      : baseNextAction.kind === 'request' && coordinatorAvailability.isError
        ? {
            ...baseNextAction,
            summary: 'Coordinator availability could not be checked.',
            detail:
              'No preparation request has been sent. Retry the status check before requesting a turn.',
            tone: 'blocked' as const,
            kind: 'blocked' as const,
          }
        : baseNextAction.kind === 'request' && !supportedCoordinator
          ? {
              ...baseNextAction,
              summary: 'The selected coordinator harness cannot accept an automatic turn.',
              detail:
                'The current turn runtime requires a Codex CLI Agent with the verified read-only path. Reauthorize with a supported Agent or continue through Advanced work.',
              tone: 'blocked' as const,
              kind: 'blocked' as const,
            }
          : baseNextAction.kind === 'request' && !coordinatorAvailable
            ? {
                ...baseNextAction,
                summary: 'The coordinator is not currently available.',
                detail: `No preparation request has been sent${coordinatorAvailability.data?.reason ? `: ${coordinatorAvailability.data.reason}` : '.'} Reauthorize with an available Agent or retry the status check.`,
                tone: 'blocked' as const,
                kind: 'blocked' as const,
              }
            : baseNextAction
    : null
  const nextActionHasControls = Boolean(
    nextAction &&
    (nextAction.kind === 'resume' ||
      nextAction.kind === 'approve' ||
      nextAction.kind === 'materialize' ||
      batchScopedCoordination ||
      (!batchScopedCoordination &&
        (nextAction.kind === 'manual' ||
          nextAction.kind === 'blocked' ||
          nextAction.kind === 'authorize')) ||
      ((reviewFindingsProjection || typedRequestProjection) &&
        (reworkAutomationQuery.isError || workUnitsQuery.isError))),
  )

  async function authorizeCoordination() {
    if (!overview || !canEditCoordinationAuthorization || !selectedCoordinator || preventSave)
      return
    setActionError(null)
    try {
      await authorize.mutateAsync({
        taskId: task.id,
        body: {
          expected_task_version: overview.task_version,
          expected_coordination_version: overview.authorization_version,
          mode,
          coordinator_task_role_id: selectedCoordinator.role.id,
          coordinator_actor: selectedCoordinator.member.actor_ref,
          envelope: buildEnvelope(overview, checks.pins, checks.dirty),
          idempotency_key: newIdempotencyKey(),
        },
      })
      setCheckDraft(undefined)
      toast.success('Task coordination authorization saved')
    } catch (error) {
      const message = getApiErrorMessage(error, 'Task coordination could not be authorized')
      setActionError(message)
      toast.error(message)
    }
  }

  const needsSave = Boolean(
    overview &&
    (checks?.dirty ||
      !plannedModeIsAuthorized ||
      overview.blockers.some((blocker) => blocker.code === 'coordination.authorization_stale') ||
      overview.mode !== mode ||
      selectedCoordinator?.value !== currentCoordinatorValue),
  )
  async function requestPlan(event?: FormEvent<HTMLFormElement>) {
    event?.preventDefault()
    if (!checks || (needsSave && preventSave)) return
    if (
      !overview ||
      batchScopedCoordination ||
      (!overview.can_request && !overview.can_authorize) ||
      turnBudgetExhausted ||
      !coordinatorAvailable ||
      !selectedCoordinator ||
      !objective.trim()
    )
      return
    setActionError(null)
    try {
      const authorization = needsSave
        ? await authorize.mutateAsync({
            taskId: task.id,
            body: {
              expected_task_version: overview.task_version,
              expected_coordination_version: overview.authorization_version,
              mode,
              coordinator_task_role_id: selectedCoordinator.role.id,
              coordinator_actor: selectedCoordinator.member.actor_ref,
              envelope: buildEnvelope(overview, checks.pins, checks.dirty),
              idempotency_key: newIdempotencyKey(),
            },
          })
        : overview
      if (needsSave) setCheckDraft(undefined)
      const response = await requestTurn.mutateAsync({
        taskId: task.id,
        body: {
          expected_task_version: authorization.task_version,
          expected_coordination_version: authorization.authorization_version,
          objective: objective.trim(),
          constraints: constraints.trim() || null,
          acceptance_criteria: acceptanceCriteria
            .split('\n')
            .map((criterion) => criterion.trim())
            .filter(Boolean),
          context: context.trim() || null,
          idempotency_key: newIdempotencyKey(),
        },
      })
      if (!response.accepted) {
        toast.message('The server did not accept the coordination request')
      } else {
        toast.success('Coordination request recorded')
      }
    } catch (error) {
      const message = getApiErrorMessage(error, 'Plan preparation could not be requested')
      setActionError(message)
      toast.error(message)
    }
  }

  async function rejectPlan() {
    if (!overview || !plan || plan.state !== 'proposed') return
    setActionError(null)
    try {
      const response = await createIntervention.mutateAsync({
        taskId: task.id,
        body: {
          kind: 'decision',
          expected_task_version: overview.task_version,
          expected_coordination_version: overview.authorization_version,
          expected_lifecycle_version: null,
          instruction: null,
          plan_artifact_id: plan.artifact_id,
          decision: 'reject',
          rationale: decisionRationale.trim() || null,
          reason: null,
          brief: null,
          idempotency_key: newIdempotencyKey(),
        },
      })
      if (response.state === 'rejected') {
        throw new Error(
          response.failure_message ?? response.failure_code ?? 'Plan decision was rejected',
        )
      }
      toast.success('Plan rejection recorded')
      setDecisionRationale('')
    } catch (error) {
      const message = getApiErrorMessage(error, 'Plan decision could not be recorded')
      setActionError(message)
      toast.error(message)
    }
  }

  async function executePlan() {
    if (!overview || !plan || !planRequest || !planExecutionAction) return
    if (overview.dispatch.state === 'paused' || overview.dispatch.state === 'cancelled') return
    setActionError(null)
    setMaterializationOutcome(null)
    try {
      const result = await execute.mutateAsync({
        taskId: task.id,
        artifactId: plan.artifact_id,
        body: {
          expected_task_version: overview.task_version,
          expected_coordination_version: overview.authorization_version,
          expected_plan_digest: plan.digest,
          expected_plan_version: plan.version,
          expected_request_version: planRequest.version,
          idempotency_key: newIdempotencyKey(),
        },
      })
      setMaterializationOutcome({
        launch_intent_accepted: result.launch_intent_accepted,
        launch_blockers: result.launch_blockers,
      })
      const successMessage =
        planExecutionAction === 'approve'
          ? 'Plan approved and executed'
          : planExecutionAction === 'execute'
            ? 'Approved plan executed'
            : 'Execution preparation retried'
      toast.success(
        result.replayed
          ? 'Execution preparation retried from the existing plan receipt'
          : successMessage,
      )
      if (!result.launch_intent_accepted) {
        toast.message('Work is prepared, but Task dispatch needs attention', {
          description:
            result.launch_blockers[0] ??
            'Forge did not accept a Task dispatch intent in this response.',
        })
      }
    } catch (error) {
      const message = getApiErrorMessage(error, 'Plan execution could not be completed')
      setActionError(message)
      toast.error(message)
      void query.refetch()
      void planQuery.refetch()
      void requestQuery.refetch()
      void planRequestQuery.refetch()
    }
  }

  function focusPlan() {
    document
      .getElementById('coordination-plan-title')
      ?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  }

  async function resumePausedTask() {
    if (!overview || overview.dispatch.state !== 'paused') return
    setActionError(null)
    try {
      const response = await createIntervention.mutateAsync({
        taskId: task.id,
        body: {
          kind: 'resume',
          expected_task_version: overview.task_version,
          expected_coordination_version: overview.authorization_version,
          expected_lifecycle_version: overview.lifecycle.version,
          instruction: null,
          plan_artifact_id: null,
          decision: null,
          rationale: null,
          reason: 'Resume requested from the guided Task flow',
          brief: null,
          idempotency_key: newIdempotencyKey(),
        },
      })
      if (response.state === 'rejected') {
        throw new Error(
          response.failure_message ?? response.failure_code ?? 'Task resume was rejected',
        )
      }
      toast.success('Task dispatch resumed. Existing work was not restarted.')
    } catch (error) {
      const message = getApiErrorMessage(error, 'Task could not be resumed')
      setActionError(message)
      toast.error(message)
    }
  }

  async function revokeAuthorization() {
    if (!overview || overview.mode === 'manual' || overview.revoked_at || !overview.can_authorize)
      return
    setActionError(null)
    try {
      const response = await createIntervention.mutateAsync({
        taskId: task.id,
        body: {
          kind: 'revoke_authorization',
          expected_task_version: overview.task_version,
          expected_coordination_version: overview.authorization_version,
          expected_lifecycle_version: null,
          instruction: null,
          plan_artifact_id: null,
          decision: null,
          rationale: null,
          reason: revokeReason.trim() || null,
          brief: null,
          idempotency_key: newIdempotencyKey(),
        },
      })
      if (response.state === 'rejected') {
        throw new Error(
          response.failure_message ?? response.failure_code ?? 'Revocation was rejected',
        )
      }
      setRevokeOpen(false)
      setRevokeReason('')
      toast.success('Coordination authorization revoked. Existing work was preserved.')
    } catch (error) {
      const message = getApiErrorMessage(error, 'Coordination authorization was not revoked')
      setActionError(message)
      toast.error(message)
    }
  }

  if (query.isLoading) {
    return (
      <section className="rounded-lg border p-4 text-sm text-muted-foreground">
        Loading Task coordination…
      </section>
    )
  }

  if (query.isError || !overview) {
    return (
      <section className="rounded-lg border p-4" aria-labelledby="task-coordination-title">
        <h2 id="task-coordination-title" className="font-semibold">
          Plan and next step
        </h2>
        <div
          role="alert"
          className="mt-3 rounded-md border border-destructive/40 p-3 text-sm text-destructive"
        >
          The Task coordination state could not be loaded. No new coordination action is available
          until Forge returns its current state.
          <Button size="sm" variant="outline" className="ml-2" onClick={() => void query.refetch()}>
            Retry
          </Button>
        </div>
      </section>
    )
  }

  return (
    <section
      className="min-w-0 space-y-4 rounded-lg border border-primary/30 bg-card p-4 sm:p-5"
      aria-labelledby="task-coordination-title"
    >
      <header className="space-y-3">
        <div className="flex min-w-0 flex-wrap items-start justify-between gap-3">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 id="task-coordination-title" className="text-lg font-semibold">
                Plan and next step
              </h2>
              <Badge variant="outline">
                {overview.mode === 'manual'
                  ? 'Manual planning'
                  : (modeOptions.find((option) => option.value === overview.mode)?.title ??
                    overview.mode)}
              </Badge>
              {overview.revoked_at ? (
                <Badge variant="destructive">Authorization revoked</Badge>
              ) : null}
              {overview.dispatch.state === 'paused' ? (
                <Badge variant="secondary">New work paused</Badge>
              ) : null}
            </div>
            <p className="mt-1 text-sm text-muted-foreground">
              Who acts, what Forge expects, and why the flow is waiting.
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <span>
              {overview.turn_count} / {overview.max_turns} preparation turns
            </span>
            <span>·</span>
            <span>{dispatchStateLabel(overview.dispatch.state)}</span>
          </div>
        </div>
        {nextAction && nextActionHasControls ? (
          <div
            role="status"
            aria-live="polite"
            className={`rounded-md border p-3 ${nextActionToneClass[nextAction.tone]}`}
          >
            <p className="text-xs font-medium uppercase tracking-wide opacity-80">
              Next step · {nextAction.owner}
            </p>
            <p className="mt-1 break-words text-sm font-semibold">{nextAction.summary}</p>
            <p className="mt-1 break-words text-sm opacity-90">{nextAction.detail}</p>
            <div className="mt-3 flex flex-wrap gap-2">
              {nextAction.kind === 'resume' ? (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={createIntervention.isPending}
                  onClick={() => void resumePausedTask()}
                >
                  {createIntervention.isPending ? 'Resuming…' : 'Resume Task'}
                </Button>
              ) : null}
              {nextAction.kind === 'approve' || nextAction.kind === 'materialize' ? (
                <Button size="sm" variant="outline" onClick={focusPlan}>
                  {planExecutionGuideLabel(planExecutionAction)}
                </Button>
              ) : null}
              {batchScopedCoordination ? (
                <Link
                  to="/projects/$projectId/plan"
                  params={{ projectId: task.project_id }}
                  className="inline-flex h-8 items-center justify-center rounded-md px-[9px] text-xs font-medium text-primary underline-offset-4 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  Open Project plan
                </Link>
              ) : null}
              {!batchScopedCoordination &&
              (nextAction.kind === 'manual' ||
                nextAction.kind === 'blocked' ||
                nextAction.kind === 'authorize') ? (
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() =>
                    isCorrectionBudgetFailure(overview.latest_request)
                      ? openTaskControl('task-saved-triage-recovery')
                      : overview.turn_count >= overview.max_turns
                        ? openTaskControl('task-autonomy-limits')
                        : overview.blockers.some(
                              (blocker) => blocker.code === 'coordination.authorization_stale',
                            )
                          ? openTaskControl('task-coordination-authorization')
                          : onOpenAdvancedWork()
                  }
                >
                  {isCorrectionBudgetFailure(overview.latest_request)
                    ? 'Continuar la decisión guardada'
                    : overview.turn_count >= overview.max_turns
                      ? 'Revisar presupuesto de coordinación'
                      : overview.blockers.some(
                            (blocker) => blocker.code === 'coordination.authorization_stale',
                          )
                        ? 'Review and save authorization'
                        : 'Open Advanced work'}
                </Button>
              ) : null}
              {(reviewFindingsProjection || typedRequestProjection) &&
              (reworkAutomationQuery.isError ||
                workUnitsQuery.isError ||
                reviewFindingsQuery.isError ||
                humanDecisionsQuery.isError) ? (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={
                    reworkAutomationQuery.isFetching ||
                    workUnitsQuery.isFetching ||
                    reviewFindingsQuery.isFetching ||
                    humanDecisionsQuery.isFetching
                  }
                  onClick={() => {
                    if (reworkAutomationQuery.isError) void reworkAutomationQuery.refetch()
                    if (workUnitsQuery.isError) void workUnitsQuery.refetch()
                    if (reviewFindingsQuery.isError) void reviewFindingsQuery.refetch()
                    if (humanDecisionsQuery.isError) void humanDecisionsQuery.refetch()
                  }}
                >
                  Retry continuation evidence
                </Button>
              ) : null}
            </div>
          </div>
        ) : null}
      </header>

      {overview.mode !== 'manual' && !overview.revoked_at && overview.can_authorize ? (
        <AdvancedOrInline
          advanced={advancedFlowExists}
          title="Advanced authorization and revoke controls"
        >
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border-subtle bg-muted/20 p-3">
            <p className="min-w-0 text-sm text-muted-foreground">
              Revoking stops automatic preparation and task dispatch under this authorization.
              Existing plans, WorkUnits, reviews, and running Executions are preserved.
            </p>
            <Button
              size="sm"
              variant="outline"
              disabled={createIntervention.isPending}
              onClick={() => setRevokeOpen(true)}
            >
              Revoke authorization…
            </Button>
          </div>
        </AdvancedOrInline>
      ) : null}

      {overview.coordinator ? (
        <div className="rounded-md border p-3">
          <p className="mb-2 text-xs font-medium uppercase tracking-wide text-muted-foreground">
            Selected coordinator
          </p>
          <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-2">
            <ActorIdentity
              actor={overview.coordinator.actor_ref}
              agents={agents}
              members={members}
              daemons={daemons}
            />
            <span className="text-sm text-muted-foreground">
              {coordinatorRole ? `${roleLabel(coordinatorRole)} · ` : ''}
              {overview.coordinator.harness ?? 'harness unavailable'} · orchestration
            </span>
          </div>
        </div>
      ) : null}

      <TaskCoordinationProfileGrants
        envelope={overview.envelope}
        team={overview.team}
        agents={agents}
      />

      {overview.blockers.length ? (
        <div
          className="space-y-2 rounded-md border border-amber-400/50 bg-amber-50 p-3 text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100"
          aria-labelledby="coordination-blockers-title"
        >
          <h3 id="coordination-blockers-title" className="text-sm font-semibold">
            Coordination needs attention
          </h3>
          <ul className="space-y-1 text-sm">
            {overview.blockers.map((blocker, index) => {
              const blockerRole = blocker.task_role_id
                ? overview.team.find((role) => role.id === blocker.task_role_id)
                : undefined
              return (
                <li key={`${blocker.code}:${index}`} className="min-w-0 break-words">
                  {conciseCoordinationBlocker(blocker.code, blocker.message)}
                  {blocker.actor_ref ? (
                    <div className="mt-1">
                      <ActorIdentity
                        actor={blocker.actor_ref}
                        agents={agents}
                        members={members}
                        daemons={daemons}
                      />
                    </div>
                  ) : null}
                  <details className="mt-1 text-xs text-muted-foreground">
                    <summary className="w-fit cursor-pointer">Technical details</summary>
                    <p className="mt-1 break-all">{blocker.message}</p>
                    {blockerRole ? <p>TaskRole: {roleLabel(blockerRole)}</p> : null}
                    {blocker.task_role_id ? (
                      <p>
                        TaskRole reference:{' '}
                        <code className="break-all">{blocker.task_role_id}</code>
                      </p>
                    ) : null}
                  </details>
                </li>
              )
            })}
          </ul>
        </div>
      ) : null}

      {actionError ? (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-destructive/40 p-3 text-sm text-destructive"
        >
          <span className="min-w-0 break-words">{actionError}</span>
          <div className="flex gap-2">
            <Button
              size="sm"
              variant="outline"
              onClick={() => {
                setActionError(null)
                void query.refetch()
              }}
            >
              Refresh state
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setActionError(null)}>
              Dismiss
            </Button>
          </div>
        </div>
      ) : null}
      {planQuery.isError ? (
        <p
          role="alert"
          className="rounded-md border border-destructive/40 p-3 text-sm text-destructive"
        >
          The exact plan could not be retrieved. Review actions are unavailable until the plan can
          be refreshed.{' '}
          <Button size="sm" variant="outline" onClick={() => void planQuery.refetch()}>
            Retry
          </Button>
        </p>
      ) : null}
      {requestQuery.isError ? (
        <p
          role="alert"
          className="rounded-md border border-destructive/40 p-3 text-sm text-destructive"
        >
          The exact coordination request could not be retrieved.{' '}
          <Button size="sm" variant="outline" onClick={() => void requestQuery.refetch()}>
            Retry
          </Button>
        </p>
      ) : null}
      {planRequestQuery.isError && plan && plan.request_id !== requestId ? (
        <p
          role="alert"
          className="rounded-md border border-destructive/40 p-3 text-sm text-destructive"
        >
          The exact coordination request for this plan could not be retrieved, so plan execution is
          disabled.{' '}
          <Button size="sm" variant="outline" onClick={() => void planRequestQuery.refetch()}>
            Retry
          </Button>
        </p>
      ) : null}

      {batchOwnsActiveAuthorization ? (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-border-subtle bg-muted/20 p-3"
        >
          <p className="min-w-0 text-sm text-muted-foreground">
            The Project batch owns this Task coordination authorization while it is running or
            paused. To switch to standalone coordination, explicitly revoke this Task authorization
            or revoke/complete the batch, then authorize again here. The old batch grant becomes
            stale and admits no more work.
          </p>
          <Link
            to="/projects/$projectId/plan"
            params={{ projectId: task.project_id }}
            className="inline-flex h-8 items-center justify-center rounded-md px-[9px] text-xs font-medium text-primary underline-offset-4 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            Open Project plan
          </Link>
        </div>
      ) : null}

      {canEditCoordinationAuthorization ? (
        <AdvancedOrInline
          advanced={advancedFlowExists && !authorizationNeedsAttention}
          addressable={canEditChecks}
          title="Advanced authorization controls"
        >
          <div
            id="task-coordination-authorization"
            tabIndex={-1}
            className="space-y-4 rounded-md border p-3"
          >
            <div>
              <h3 className="font-medium">
                {overview.mode === 'manual' || overview.revoked_at
                  ? 'Authorize a Task coordinator'
                  : 'Change Task coordination authorization'}
              </h3>
              <p className="mt-1 text-sm text-muted-foreground">
                Choose a current Agent member of a role that has the orchestration capability. The
                current turn runtime supports the Codex CLI path; Forge checks the selected Agent
                and host again before admission.
              </p>
            </div>
            {choices.length ? (
              <div className="space-y-2">
                <Label htmlFor="coordination-coordinator">
                  Coordinator (name · harness · host · role)
                </Label>
                <select
                  id="coordination-coordinator"
                  value={coordinatorKey}
                  onChange={(event) => setCoordinatorKey(event.target.value)}
                  className="flex h-10 w-full min-w-0 rounded-md border border-input bg-background px-3 py-2 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {choices.map((choice) => (
                    <option key={choice.value} value={choice.value}>
                      {choice.label}
                    </option>
                  ))}
                </select>
                {selectedCoordinator ? (
                  <div
                    role="status"
                    className="flex flex-wrap items-center gap-2 rounded-md bg-muted/30 px-3 py-2 text-xs text-muted-foreground"
                  >
                    <span>
                      {coordinatorAvailability.isLoading
                        ? 'Checking the selected Agent and host…'
                        : coordinatorAvailability.isError
                          ? 'Current availability could not be checked.'
                          : coordinatorAvailability.data?.available
                            ? `Available on ${daemons.find((daemon) => daemon.id === coordinatorAvailability.data.resolved_daemon_id)?.hostname ?? 'the resolved host'}.`
                            : `Not currently available (${coordinatorAvailability.data?.effective_status ?? 'status unavailable'}). ${coordinatorAvailability.data?.reason ?? ''}`}
                    </span>
                    {coordinatorAvailability.isError ? (
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={() => void coordinatorAvailability.refetch()}
                      >
                        Retry status
                      </Button>
                    ) : null}
                  </div>
                ) : null}
              </div>
            ) : (
              <div className="rounded-md border border-dashed p-3">
                <p className="text-sm font-medium">
                  No eligible coordinator is available in this Task team.
                </p>
                <p className="mt-1 text-sm text-muted-foreground">
                  Automatic coordination requires an active Codex CLI Agent in a Task role with
                  orchestration capability. You can change this Task&apos;s roles in Advanced work,
                  or reuse a Project team template so new Tasks start with eligible members.
                </p>
                <div className="mt-3 flex flex-wrap gap-2">
                  <Button size="sm" variant="outline" onClick={onOpenAdvancedWork}>
                    Open Advanced work
                  </Button>
                  <Link
                    to="/projects/$projectId/settings/$tab"
                    params={{ projectId: task.project_id, tab: 'workers' }}
                    className="inline-flex h-8 items-center justify-center rounded-md px-[9px] text-xs font-medium text-primary underline-offset-4 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    Manage Project team &amp; templates
                  </Link>
                </div>
              </div>
            )}
            <fieldset className="space-y-3" disabled={!choices.length}>
              <legend className="text-sm font-medium">How much autonomy do you authorize?</legend>
              {modeOptions.map((option) => (
                <label
                  key={option.value}
                  className={`flex min-w-0 cursor-pointer gap-3 rounded-md border p-3 ${mode === option.value ? 'border-primary bg-primary/5' : ''}`}
                >
                  <input
                    type="radio"
                    name="coordination-mode"
                    value={option.value}
                    checked={mode === option.value}
                    onChange={() => setMode(option.value)}
                    className="mt-1 accent-primary"
                  />
                  <span className="min-w-0">
                    <span className="block text-sm font-medium">{option.title}</span>
                    <span className="mt-1 block text-sm text-muted-foreground">
                      {option.description}
                    </span>
                  </span>
                </label>
              ))}
            </fieldset>
            {canEditChecks && checks ? (
              <AcceptanceEditor
                task={task}
                overview={overview}
                selection={checks}
                loading={catalog.isLoading}
                error={catalog.isError}
                change={setCheckDraft}
              />
            ) : restricted ? (
              <p>{label('checksOwner')}</p>
            ) : null}
            <details className="text-xs text-muted-foreground">
              <summary className="w-fit cursor-pointer">
                Current coordination limits and team snapshot
              </summary>
              <div className="mt-2 space-y-2">
                <p>
                  Team digest: <code className="break-all">{overview.team_digest}</code>
                </p>
                <p>
                  Limits digest: <code className="break-all">{overview.envelope_digest}</code>
                </p>
                <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2">
                  {JSON.stringify(overview.envelope, null, 2)}
                </pre>
                <p>
                  Authorization version {overview.authorization_version} · Task version{' '}
                  {overview.task_version}
                </p>
              </div>
            </details>
            <Button
              size="sm"
              onClick={() => void authorizeCoordination()}
              disabled={!selectedCoordinator || authorize.isPending || preventSave}
              className={overview.mode === 'manual' ? 'hidden' : undefined}
            >
              {authorize.isPending ? 'Saving authorization…' : 'Save authorization'}
            </Button>
          </div>
        </AdvancedOrInline>
      ) : null}

      {plannedModeIsAuthorized && turnBudgetExhausted ? (
        <div
          role="status"
          className="rounded-md border border-amber-400/60 bg-amber-50 p-3 text-sm text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100"
        >
          <p className="font-medium">Preparation-turn limit reached</p>
          <p className="mt-1">
            {batchScopedCoordination &&
            overview.project_plan_batch_scope?.blocker ===
              'coordination:coordination.budget_exhausted' ? (
              nextAction?.detail
            ) : (
              <>
                Forge recorded {overview.turn_count} of {overview.max_turns} preparation turns. No
                further automatic turn will be admitted. Existing plans and WorkUnits are preserved;
                continue through Advanced work or ask a Project owner to decide a new Task budget.
              </>
            )}
          </p>
          <Button size="sm" variant="outline" className="mt-3" onClick={onOpenAdvancedWork}>
            Continue with Advanced work
          </Button>
        </div>
      ) : null}

      {preparePlanAvailable ? (
        <AdvancedOrInline advanced={advancedFlowExists} title="Advanced plan preparation">
          <form
            id="coordination-start-form"
            onSubmit={(event) => void requestPlan(event)}
            className="space-y-4 rounded-md border p-3"
          >
            <div>
              <h3 className="font-medium">Prepare a plan from the Task objective</h3>
              <p className="mt-1 text-sm text-muted-foreground">
                Preparing a plan authorizes this coordinator and the selected mode for this Task.
                The coordinator creates the work breakdown, including its proposed WorkUnits. Forge
                may execute it automatically only when the saved authorization and envelope allow
                it; otherwise you review and approve the exact plan.
              </p>
            </div>
            <div className="space-y-2">
              <Label htmlFor="coordination-objective">Outcome</Label>
              <Textarea
                id="coordination-objective"
                value={objective}
                onChange={(event) => setObjective(event.target.value)}
                required
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor="coordination-constraints">Constraints and boundaries</Label>
              <Textarea
                id="coordination-constraints"
                value={constraints}
                onChange={(event) => setConstraints(event.target.value)}
                placeholder="Scope, read/write boundaries, and actions that remain out of scope…"
              />
              <p className="text-xs text-muted-foreground">
                This context does not grant new permissions. Forge checks the Task team’s current
                authority and the selected host before acting.
              </p>
            </div>
            <div className="space-y-2">
              <Label htmlFor="coordination-acceptance">Acceptance criteria</Label>
              <Textarea
                id="coordination-acceptance"
                value={acceptanceCriteria}
                onChange={(event) => setAcceptanceCriteria(event.target.value)}
                placeholder="One criterion per line"
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor="coordination-context">Additional context</Label>
              <Textarea
                id="coordination-context"
                value={context}
                onChange={(event) => setContext(event.target.value)}
              />
            </div>
            <Button
              size="sm"
              type="submit"
              disabled={
                !objective.trim() ||
                requestTurn.isPending ||
                authorize.isPending ||
                (needsSave && preventSave)
              }
            >
              {requestTurn.isPending || authorize.isPending ? 'Preparing plan…' : 'Prepare plan'}
            </Button>
          </form>
        </AdvancedOrInline>
      ) : null}

      {plannedModeIsAuthorized &&
      overview.can_request &&
      !batchScopedCoordination &&
      !turnBudgetExhausted &&
      !coordinatorAvailable ? (
        <div
          role={coordinatorAvailability.isError ? 'alert' : 'status'}
          className="rounded-md border border-dashed p-3 text-sm text-muted-foreground"
        >
          {coordinatorAvailability.isLoading
            ? 'Checking whether the current coordinator can accept a turn…'
            : coordinatorAvailability.isError
              ? 'Forge availability could not be checked. No coordination turn has been submitted.'
              : !supportedCoordinator
                ? 'The current coordinator is not a Codex CLI Agent. Reauthorize with a supported coordinator before preparing a plan.'
                : `No preparation request was sent because the coordinator is not currently available${coordinatorAvailability.data?.reason ? `: ${coordinatorAvailability.data.reason}` : '.'}`}
          {coordinatorAvailability.isError ? (
            <Button
              size="sm"
              variant="outline"
              className="ml-2"
              onClick={() => void coordinatorAvailability.refetch()}
            >
              Retry status
            </Button>
          ) : null}
        </div>
      ) : null}

      {!plannedModeIsAuthorized && !overview.can_authorize ? (
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-md border border-dashed p-3">
          <div className="min-w-0">
            <p className="text-sm font-medium">Manual work remains available</p>
            <p className="mt-1 text-sm text-muted-foreground">
              Edit roles, memberships, and WorkUnits in the advanced path. Coordination actions
              remain unavailable unless the server allows them.
            </p>
          </div>
          <Button size="sm" variant="outline" onClick={onOpenAdvancedWork}>
            Open Advanced work
          </Button>
        </div>
      ) : null}

      {request ? (
        <article
          className="min-w-0 rounded-md border bg-muted/10 p-3"
          aria-labelledby="coordination-request-title"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 id="coordination-request-title" className="font-medium">
              {latestRequestIsTyped
                ? `Latest ${coordinationRequestKindLabel(request).toLowerCase()} request`
                : 'Latest preparation request'}
            </h3>
            <Badge variant="outline">{coordinationRequestKindLabel(request)}</Badge>
            <Badge
              variant={
                request.state === 'failed' || request.state === 'uncertain'
                  ? 'destructive'
                  : 'outline'
              }
            >
              {reviewFindingsProjection?.stateLabel ??
                typedRequestProjection?.stateLabel ??
                requestStateLabels[request.state]}
            </Badge>
          </div>
          {reviewFindingsProjection ? (
            <div className="mt-2 space-y-2 rounded-md border bg-background/60 p-3 text-sm">
              <p className="font-medium">
                Request kind · Review findings · {reviewFindingsProjection.stateLabel}
              </p>
              <div className="space-y-1 break-all text-xs text-muted-foreground">
                <p>
                  {reviewFindingsProjection.reportId
                    ? 'Exact ReviewReport source is attached.'
                    : 'Exact ReviewReport source is unavailable.'}
                </p>
                <p>
                  {reviewFindingsProjection.producerExecutionId
                    ? 'Reviewer producer Execution source is attached.'
                    : 'Reviewer producer Execution source is unavailable.'}
                </p>
                {request.execution_id ? <p>Coordinator disposition is recorded.</p> : null}
              </div>
              {reviewFindingsProjection.triage ? (
                <p className="text-xs text-muted-foreground">
                  The coordinator recorded a disposition for this exact report. This does not
                  approve the ReviewReport, satisfy a Gate, or set TaskLifecycle to done.
                </p>
              ) : null}
              {reviewFindingsProjection.pendingHumanDecision ? (
                <p className="break-words text-sm text-amber-800 dark:text-amber-200">
                  Human question pending: {reviewFindingsProjection.pendingHumanDecision.question}
                </p>
              ) : reviewFindingsProjection.findingProgress.length &&
                reviewFindingsProjection.humanDecisionState === 'loaded' ? (
                <p className="text-xs text-muted-foreground">
                  No Human question is pending in the loaded decision records. Open findings below
                  remain open; held findings are not resolved.
                </p>
              ) : reviewFindingsProjection.findingProgress.length ? (
                <p className="text-xs text-muted-foreground">
                  {reviewFindingsProjection.humanDecisionState === 'error'
                    ? 'Human decision records could not be loaded. Forge does not infer that a finding is held or pending.'
                    : 'Human decision records are loading. Forge does not infer that a finding is held or pending yet.'}
                </p>
              ) : null}
              {reviewFindingsProjection.findingProgress.length ? (
                <p className="break-words text-xs text-muted-foreground">
                  {reviewFindingsProjection.findingProgress.length} open finding
                  {reviewFindingsProjection.findingProgress.length === 1 ? '' : 's'}
                  {reviewFindingsProjection.heldFindings.length
                    ? ` · ${reviewFindingsProjection.heldFindings.length} held by recorded decisions`
                    : ''}
                  {reviewFindingsProjection.actionableHumanFindings.length
                    ? ` · ${reviewFindingsProjection.actionableHumanFindings.length} without a recorded Human decision`
                    : ''}
                  {reviewFindingsProjection.correctionWorkUnits.length
                    ? ` · ${reviewFindingsProjection.correctionWorkUnits.length} exact correction WorkUnit${reviewFindingsProjection.correctionWorkUnits.length === 1 ? '' : 's'}`
                    : ''}
                </p>
              ) : null}
              {reviewFindingsProjection.correctionWorkUnits.length ? (
                <p className="break-words text-xs text-muted-foreground">
                  Correction progress:{' '}
                  {reviewFindingsProjection.correctionWorkUnits
                    .map(
                      (unit) =>
                        `${unit.id} (${unit.status}${
                          unit.readiness.active_execution_ids.length ? ', active Execution' : ''
                        })`,
                    )
                    .join(', ')}
                </p>
              ) : null}
              {reviewFindingsProjection.blockers.length ? (
                <ul className="list-disc space-y-1 pl-5 text-xs text-amber-800 dark:text-amber-200">
                  {reviewFindingsProjection.blockers.map((blocker) => (
                    <li key={blocker}>{blocker}</li>
                  ))}
                </ul>
              ) : null}
              <details className="text-xs text-muted-foreground">
                <summary className="w-fit cursor-pointer">Full immutable source references</summary>
                <div className="mt-2 space-y-1 break-all">
                  <p>Request ID: {request.id}</p>
                  <p>ReviewReport: {reviewFindingsProjection.reportId ?? 'unavailable'}</p>
                  <p>Report digest: {reviewFindingsProjection.reportDigest ?? 'unavailable'}</p>
                  <p>
                    Reviewer producer Execution:{' '}
                    {reviewFindingsProjection.producerExecutionId ?? 'unavailable'}
                  </p>
                  {request.execution_id ? (
                    <p>Coordinator Execution: {request.execution_id}</p>
                  ) : null}
                  {reviewFindingsProjection.findingProgress.slice(0, 8).map((progress) => (
                    <p key={progress.finding.id}>
                      {progress.finding.severity} finding {progress.finding.id} ·{' '}
                      {progress.statusLabel} · report {progress.finding.report_artifact_id}
                    </p>
                  ))}
                  {reviewFindingsProjection.correctionWorkUnits.map((unit) => (
                    <p key={unit.id}>
                      Correction WorkUnit {unit.id} · {unit.status}
                      {unit.readiness.active_execution_ids.length
                        ? ` · active Execution ${unit.readiness.active_execution_ids.join(', ')}`
                        : ''}
                    </p>
                  ))}
                  <div className="flex flex-wrap gap-2">
                    {reviewFindingsProjection.reportId ? (
                      <CopyReferenceButton
                        value={reviewFindingsProjection.reportId}
                        label="ReviewReport ID"
                      />
                    ) : null}
                    {reviewFindingsProjection.reportDigest ? (
                      <CopyReferenceButton
                        value={reviewFindingsProjection.reportDigest}
                        label="ReviewReport digest"
                      />
                    ) : null}
                  </div>
                </div>
              </details>
            </div>
          ) : typedRequestProjection ? (
            <div className="mt-2 space-y-2 rounded-md border bg-background/60 p-3 text-sm">
              <p className="font-medium">
                Request kind · {typedRequestProjection.kindLabel} ·{' '}
                {typedRequestProjection.stateLabel}
              </p>
              <p>{typedRequestProjection.action.summary}</p>
              <p className="text-sm text-muted-foreground">
                {typedRequestProjection.action.detail}
              </p>
              <details className="text-xs text-muted-foreground">
                <summary className="w-fit cursor-pointer">Full immutable source references</summary>
                <div className="mt-2 space-y-1 break-all">
                  <p>Request ID: {request.id}</p>
                  {request.resumes_request_id ? (
                    <p>Paused request: {request.resumes_request_id}</p>
                  ) : null}
                  {request.source_subject_id ? <p>Source: {request.source_subject_id}</p> : null}
                  {request.execution_id ? (
                    <p>Coordinator Execution: {request.execution_id}</p>
                  ) : null}
                  {request.failure_message ? (
                    <p role="alert">Recorded failure: {request.failure_message}</p>
                  ) : null}
                </div>
              </details>
            </div>
          ) : (
            <p className="mt-2 break-words text-sm">{request.brief.objective}</p>
          )}
          {!reviewFindingsProjection && !typedRequestProjection && request.brief.constraints ? (
            <p className="mt-1 whitespace-pre-wrap break-words text-sm text-muted-foreground">
              Constraints: {request.brief.constraints}
            </p>
          ) : null}
          {!reviewFindingsProjection &&
          !typedRequestProjection &&
          request.brief.acceptance_criteria.length ? (
            <ul className="mt-2 list-disc space-y-1 pl-5 text-sm text-muted-foreground">
              {request.brief.acceptance_criteria.map((criterion, index) => (
                <li key={`${index}:${criterion}`} className="break-words">
                  {criterion}
                </li>
              ))}
            </ul>
          ) : null}
          {request.state === 'uncertain' ? (
            <p className="mt-2 text-sm text-amber-700 dark:text-amber-300">
              The provider outcome is uncertain. Forge will not automatically repeat the external
              start.
            </p>
          ) : null}
          {!typedRequestProjection && request.failure_message ? (
            <p role="alert" className="mt-2 break-words text-sm text-destructive">
              {request.failure_message}
            </p>
          ) : null}
          {request.failure_code ? (
            <p className="mt-1 text-xs text-muted-foreground">Failure: {request.failure_code}</p>
          ) : null}
          <details className="mt-2 text-xs text-muted-foreground">
            <summary className="w-fit cursor-pointer">Request references</summary>
            <div className="mt-1 space-y-1">
              <p>
                Objective digest: <code className="break-all">{request.objective_digest}</code>
              </p>
              <p>
                Request digest: <code className="break-all">{request.request_digest}</code>
              </p>
              <p>
                Authorization version {request.authorization_version} · request version{' '}
                {request.version}
              </p>
              {request.wake_id ? (
                <p>
                  Wake: <code className="break-all">{request.wake_id}</code>
                </p>
              ) : null}
              {request.execution_id ? (
                <p>
                  Execution: <code className="break-all">{request.execution_id}</code>
                </p>
              ) : null}
            </div>
          </details>
        </article>
      ) : null}

      {plan ? (
        <article
          className="min-w-0 space-y-4 rounded-md border p-3"
          aria-labelledby="coordination-plan-title"
        >
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div className="min-w-0">
              <h3 id="coordination-plan-title" className="font-medium">
                Prepared work plan
              </h3>
              <p className="mt-1 break-all text-xs text-muted-foreground">
                Digest {shortDigest(plan.digest)} · {plan.work_units.length} planned work item
                {plan.work_units.length === 1 ? '' : 's'}
              </p>
            </div>
            <Badge
              variant={
                plan.state === 'rejected' || plan.state === 'superseded' ? 'secondary' : 'outline'
              }
            >
              {planStateLabels[plan.state]}
            </Badge>
          </div>
          {plan.state === 'proposed' && plan.proposal_id === null ? (
            <p
              role="status"
              className="rounded-md border border-border-subtle bg-muted/20 p-3 text-sm text-muted-foreground"
            >
              This proposal has no generic Proposal decision. If it came from a scope or authority
              replan, use its exact Human decision in this Task&apos;s coordinator replan records.
              Approve and execute cannot substitute for that decision.
            </p>
          ) : null}
          {planAuthorizationChanged && (plan.state === 'proposed' || plan.state === 'approved') ? (
            <p
              role="status"
              className="rounded-md border border-amber-400/60 bg-amber-50 p-3 text-sm text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100"
            >
              The Task authorization changed after this plan was prepared. Approving and executing
              revalidates this exact plan against the current authorization. Compatible changes can
              reuse the same plan; an incompatible team, scope, or envelope change returns a
              concrete error instead of creating its WorkUnits.
            </p>
          ) : null}
          {batchScopedCoordination ? (
            <div
              role="status"
              className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border-subtle bg-muted/20 p-3"
            >
              <p className="min-w-0 text-sm text-muted-foreground">
                The Project batch owns this plan and its coordination authorization. Generic Task
                approve, execute, and retry actions are unavailable; use the Project batch controls.
              </p>
              <Link
                to="/projects/$projectId/plan"
                params={{ projectId: task.project_id }}
                className="inline-flex h-8 items-center justify-center rounded-md px-[9px] text-xs font-medium text-primary underline-offset-4 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                Open Project plan
              </Link>
            </div>
          ) : null}
          {plan.repository_set ? (
            <section
              className="space-y-2 rounded-md border p-3"
              aria-label="Proposed repository set"
            >
              <h4 className="text-sm font-medium">Proposed repository set</h4>
              <ul className="space-y-1 text-sm">
                {plan.repository_set.map((repository) => (
                  <li key={repository.repo_id} className="flex flex-wrap items-center gap-2">
                    <Badge variant="outline">{repository.role.replaceAll('_', ' ')}</Badge>
                    <code className="break-all">{repository.repo_id}</code>
                  </li>
                ))}
              </ul>
              <p className="text-xs text-muted-foreground">
                A changed set requires the exact Human decision before execution.
              </p>
            </section>
          ) : null}
          {plan.work_units.length ? (
            <ol className="grid min-w-0 gap-3 lg:grid-cols-2">
              {plan.work_units.map((unit) => {
                const role = overview.team.find((item) => item.role === unit.role)
                return (
                  <li key={unit.key} className="min-w-0 space-y-2 rounded-md border p-3">
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0">
                        <h4 className="break-words text-sm font-semibold">{unit.title}</h4>
                        <p className="mt-1 text-xs text-muted-foreground">
                          {role ? roleLabel(role) : unit.role.replaceAll('_', ' ')}
                        </p>
                      </div>
                      <Badge variant="outline">
                        {unit.requires_integration
                          ? 'Integration required'
                          : 'No integration required'}
                      </Badge>
                    </div>
                    <p className="whitespace-pre-wrap break-words text-sm text-muted-foreground">
                      {unit.scope}
                    </p>
                    {unit.assigned_actor ? (
                      <ActorIdentity
                        actor={unit.assigned_actor}
                        agents={agents}
                        members={members}
                        daemons={daemons}
                      />
                    ) : (
                      <p className="text-xs text-muted-foreground">
                        No Actor is assigned in this plan.
                      </p>
                    )}
                    {unit.acceptance.length ? (
                      <div>
                        <p className="text-xs font-medium">Acceptance</p>
                        <ul className="mt-1 list-disc space-y-1 pl-5 text-xs text-muted-foreground">
                          {unit.acceptance.map((criterion, index) => (
                            <li key={`${index}:${criterion}`} className="break-words">
                              {criterion}
                            </li>
                          ))}
                        </ul>
                      </div>
                    ) : null}
                    <details className="text-xs text-muted-foreground">
                      <summary className="w-fit cursor-pointer">
                        Dependencies and technical context
                      </summary>
                      <div className="mt-2 space-y-1 break-words">
                        <p>
                          Plan key: <code>{unit.key}</code>
                        </p>
                        {unit.parent_key ? (
                          <p>
                            Parent plan key: <code>{unit.parent_key}</code>
                          </p>
                        ) : null}
                        <p>
                          Depends on:{' '}
                          {unit.depends_on.length ? unit.depends_on.join(', ') : 'No prerequisites'}
                        </p>
                        {unit.review_subject_key ? (
                          <p>
                            Review subject key: <code>{unit.review_subject_key}</code>
                          </p>
                        ) : null}
                        {unit.execution_instructions ? (
                          <p className="whitespace-pre-wrap">
                            Instructions: {unit.execution_instructions}
                          </p>
                        ) : null}
                        {unit.artifact_inputs.map((artifactId) => (
                          <div key={artifactId} className="flex min-w-0 items-center gap-1">
                            <span>Artifact:</span>
                            <code className="min-w-0 break-all">{artifactId}</code>
                            <CopyReferenceButton value={artifactId} label="Artifact ID" />
                          </div>
                        ))}
                      </div>
                    </details>
                  </li>
                )
              })}
            </ol>
          ) : (
            <p className="text-sm text-muted-foreground">
              The server returned a plan with no WorkUnits.
            </p>
          )}

          {plan.state === 'proposed' && plan.proposal_id && !latestRequestIsTyped ? (
            <div className="space-y-3 rounded-md bg-muted/20 p-3">
              <p className="text-sm">
                {batchScopedCoordination
                  ? 'Review this exact digest and its proposed WorkUnits. This plan is owned by the Project batch; use the Project batch controls to decide or execute it. Rejection keeps the proposal in its recorded history.'
                  : 'Review this exact digest and its proposed WorkUnits. Approve and execute records the Human decision, creates the WorkUnits, and requests normal Task dispatch in one action. Rejection keeps the proposal in its recorded history.'}
              </p>
              <div className="space-y-2">
                <Label htmlFor="plan-decision-rationale">Rejection note (optional)</Label>
                <Input
                  id="plan-decision-rationale"
                  value={decisionRationale}
                  onChange={(event) => setDecisionRationale(event.target.value)}
                  placeholder="Recorded only if you reject this proposal"
                />
              </div>
              {planExecutionPaused ? (
                <div className="space-y-2 rounded-md border p-3">
                  <p className="text-sm text-muted-foreground">
                    The Task is paused. Resume it before approving and executing this plan; no
                    WorkUnit is created while dispatch is paused. You can still reject the proposal.
                  </p>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={createIntervention.isPending}
                    onClick={() => void resumePausedTask()}
                  >
                    {createIntervention.isPending ? 'Resuming…' : 'Resume Task to continue'}
                  </Button>
                </div>
              ) : null}
              <div className="flex flex-wrap gap-2">
                {!planExecutionPaused && !batchScopedCoordination ? (
                  <Button
                    size="sm"
                    disabled={
                      !planRequest ||
                      planExecutionAction !== 'approve' ||
                      execute.isPending ||
                      planQuery.isError ||
                      planRequestQuery.isError
                    }
                    onClick={() => void executePlan()}
                  >
                    {execute.isPending ? 'Approving and executing…' : 'Approve and execute'}
                  </Button>
                ) : null}
                <Button
                  size="sm"
                  variant="outline"
                  disabled={createIntervention.isPending || planQuery.isError}
                  onClick={() => void rejectPlan()}
                >
                  Reject proposal
                </Button>
              </div>
              {!planExecutionPaused && !planRequest ? (
                <p className="text-xs text-muted-foreground">
                  The exact coordination request version is not available, so approval and execution
                  are disabled.
                </p>
              ) : null}
            </div>
          ) : null}

          {plan.materialization ? (
            <div className="space-y-2 rounded-md border border-emerald-700/30 bg-emerald-50 p-3 text-emerald-950 dark:border-emerald-400/30 dark:bg-emerald-950/20 dark:text-emerald-100">
              <p className="text-sm font-medium">Materialization receipt returned by Forge</p>
              <p className="text-sm">
                {plan.materialization.work_unit_ids.length} WorkUnit ID
                {plan.materialization.work_unit_ids.length === 1 ? '' : 's'} recorded. Current
                dispatch: {dispatchStateLabel(overview.dispatch.state)}.
              </p>
              {planExecutionAction === 'retry' ? (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={
                    !planRequest ||
                    execute.isPending ||
                    planQuery.isError ||
                    planRequestQuery.isError
                  }
                  onClick={() => void executePlan()}
                >
                  {execute.isPending
                    ? 'Retrying execution preparation…'
                    : 'Retry execution preparation'}
                </Button>
              ) : null}
              {planExecutionPaused ? (
                <div className="space-y-2">
                  <p className="text-sm text-muted-foreground">
                    The Task is paused, so Forge will not retry execution preparation yet. Resume
                    the Task first; existing WorkUnits are preserved.
                  </p>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={createIntervention.isPending}
                    onClick={() => void resumePausedTask()}
                  >
                    {createIntervention.isPending ? 'Resuming…' : 'Resume Task to continue'}
                  </Button>
                </div>
              ) : null}
              {materializedOnlyCancelled ? (
                <p className="text-sm">
                  Every WorkUnit from this plan is cancelled and remains in history. Prepare a new
                  plan or create work in Advanced work; retrying execution would not create work.
                </p>
              ) : null}
              {materializedOnlyHuman && planExecutionAction === null ? (
                <p className="text-sm">
                  Human-assigned WorkUnits remain pending for their assigned person. No Agent work
                  is waiting for dispatch from this plan.
                </p>
              ) : null}
              <details className="text-xs">
                <summary className="w-fit cursor-pointer">Receipt and WorkUnit references</summary>
                <div className="mt-2 space-y-2">
                  <p>
                    Receipt digest:{' '}
                    <code className="break-all">{plan.materialization.receipt_digest}</code>
                  </p>
                  <ul className="space-y-1">
                    {plan.materialization.work_unit_ids.map((id) => (
                      <li key={id} className="flex min-w-0 items-center gap-1">
                        <code className="min-w-0 break-all">{id}</code>
                        <CopyReferenceButton value={id} label="WorkUnit ID" />
                      </li>
                    ))}
                  </ul>
                </div>
              </details>
            </div>
          ) : plan.state === 'proposed' || plan.state === 'approved' ? (
            <p className="rounded-md border border-dashed p-3 text-sm text-muted-foreground">
              No WorkUnit has been created from this plan yet. Approve and execute the plan to
              create its WorkUnits and request normal Task dispatch.
            </p>
          ) : null}

          {materializationOutcome ? (
            <div
              role={materializationOutcome.launch_intent_accepted ? 'status' : 'alert'}
              className="rounded-md border p-3 text-sm"
            >
              {materializationOutcome.launch_intent_accepted ? (
                <p>
                  Forge accepted the Task dispatch intent. This does not claim that a provider has
                  started work.
                </p>
              ) : (
                <p>
                  WorkUnits were prepared, but Forge did not accept a Task dispatch intent. Review
                  the concrete blockers below and use Retry execution preparation after resolving
                  them.
                </p>
              )}
              {materializationOutcome.launch_blockers.length ? (
                <ul className="mt-2 list-disc pl-5 text-muted-foreground">
                  {materializationOutcome.launch_blockers.map((blocker) => (
                    <li key={blocker} className="break-words">
                      {blocker}
                    </li>
                  ))}
                </ul>
              ) : null}
            </div>
          ) : null}

          {plan.state === 'approved' && !plan.materialization ? (
            <div className="space-y-2 rounded-md border p-3">
              <p className="text-sm">This approved plan has no materialization receipt yet.</p>
              {batchScopedCoordination ? null : overview.dispatch.state === 'paused' ? (
                <>
                  <p className="text-sm text-muted-foreground">
                    The Task is paused, so Forge will not execute this plan yet. Resume the Task
                    first; no worker is started by this plan alone.
                  </p>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={createIntervention.isPending}
                    onClick={() => void resumePausedTask()}
                  >
                    {createIntervention.isPending ? 'Resuming…' : 'Resume Task to continue'}
                  </Button>
                </>
              ) : (
                <>
                  <Button
                    size="sm"
                    disabled={
                      !planRequest ||
                      planExecutionAction !== 'execute' ||
                      execute.isPending ||
                      planQuery.isError ||
                      planRequestQuery.isError
                    }
                    onClick={() => void executePlan()}
                  >
                    {execute.isPending ? 'Executing approved plan…' : 'Execute approved plan'}
                  </Button>
                  {!planRequest ? (
                    <p className="text-xs text-muted-foreground">
                      The exact coordination request version is not available, so execution is
                      disabled.
                    </p>
                  ) : null}
                </>
              )}
            </div>
          ) : null}

          <details className="text-xs text-muted-foreground">
            <summary className="w-fit cursor-pointer">Plan integrity references</summary>
            <div className="mt-2 space-y-1 break-all">
              <p>
                Plan Artifact: <code>{plan.artifact_id}</code>
              </p>
              <p>
                Plan digest: <code>{plan.digest}</code>
              </p>
              <p>
                Team digest: <code>{plan.team_digest}</code>
              </p>
              <p>
                Envelope digest: <code>{plan.envelope_digest}</code>
              </p>
              <p>
                Objective digest: <code>{plan.objective_digest}</code>
              </p>
              <p>
                Plan version {plan.version} · Task version {plan.task_version} · authorization
                version {plan.authorization_version}
              </p>
              <div className="flex flex-wrap gap-2">
                <CopyReferenceButton value={plan.artifact_id} label="Plan Artifact ID" />
                <CopyReferenceButton value={plan.digest} label="Plan digest" />
              </div>
            </div>
          </details>
        </article>
      ) : null}

      {overview.review_triage?.length ? (
        <section className="space-y-3 rounded-lg border p-4">
          <div>
            <h3 className="font-medium">Coordinator review triage history</h3>
            <p className="mt-1 text-xs text-muted-foreground">
              Each disposition is bound to one ReviewReport. Triage does not change its verdict,
              satisfy a Gate, or complete the Task.
            </p>
          </div>
          {overview.review_triage.map((triage) => (
            <article
              key={triage.review_report_artifact_id}
              className="rounded-md border p-3 text-sm"
            >
              <p className="font-medium">
                {triage.disposition === 'correct'
                  ? 'Findings confirmed for correction'
                  : triage.disposition === 'recheck'
                    ? 'Fresh review WorkUnit recorded'
                    : triage.disposition === 'defer'
                      ? 'Findings deferred for follow-up'
                      : 'Human-routed findings recorded (historical)'}
              </p>
              <p className="mt-2 whitespace-pre-wrap">{triage.rationale}</p>
              <p className="mt-2 whitespace-pre-wrap text-muted-foreground">
                {triage.instructions}
              </p>
              <details className="mt-2 text-xs text-muted-foreground">
                <summary className="cursor-pointer">Exact report and decision provenance</summary>
                <p className="mt-1 break-all">Report: {triage.review_report_artifact_id}</p>
                <p className="break-all">Coordinator Execution: {triage.execution_id}</p>
                {triage.review_work_unit_id ? (
                  <p className="break-all">New review WorkUnit: {triage.review_work_unit_id}</p>
                ) : null}
              </details>
            </article>
          ))}
        </section>
      ) : null}
      <TaskValidationPanel task={task} />
      <TaskPrFeedbackPanel task={task} />
      <TaskPrActionsPanel task={task} members={members} />
      <AdvancedOrInline
        advanced={advancedFlowExists}
        title="Advanced quality and intervention controls"
      >
        <TaskQualityRequestsPanel
          task={task}
          coordination={overview}
          agents={agents}
          members={members}
          daemons={daemons}
        />
        <TaskInterventionsPanel task={task} coordination={overview} />
      </AdvancedOrInline>
      {showAutonomyLimits ? (
        <TaskAutonomyLimitsPanel taskId={task.id} canManage={canManageLimits} />
      ) : null}

      <Dialog open={revokeOpen} onOpenChange={setRevokeOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Revoke coordination authorization?</DialogTitle>
            <DialogDescription>
              Forge stops automatic preparation and task dispatch under this authorization. Existing
              plans, WorkUnits, reviews, and running Executions are preserved. Running Executions
              are not silently stopped. You can authorize coordination again later.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-2">
            <Label htmlFor="coordination-revoke-reason">Reason (optional)</Label>
            <Textarea
              id="coordination-revoke-reason"
              value={revokeReason}
              onChange={(event) => setRevokeReason(event.target.value)}
              placeholder="Why should automatic coordination stop?"
            />
          </div>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={createIntervention.isPending}
              onClick={() => setRevokeOpen(false)}
            >
              Keep authorization
            </Button>
            <Button
              type="button"
              variant="destructive"
              disabled={createIntervention.isPending}
              onClick={() => void revokeAuthorization()}
            >
              {createIntervention.isPending ? 'Revoking…' : 'Revoke authorization'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </section>
  )
}
