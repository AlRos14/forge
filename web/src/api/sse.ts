import { useEffect } from 'react'
import { matchQuery, type InvalidateQueryFilters, type QueryClient } from '@tanstack/react-query'

import { qk } from '@/api/query-keys'
import { apiFetch } from '@/api/client'
import { useAuthStore } from '@/stores/auth'
import type { EventTicketResponse, ForgeEvent, PublicEventType } from '@/types/generated'

type InvalidationTarget = Pick<QueryClient, 'invalidateQueries'>
type SsePayload = ForgeEvent

type BrowserEvents = { dispatch: (name: string, detail: SsePayload) => void }

const REVIEW_RANGE_EVENTS: readonly PublicEventType[] = [
  'task.review_policy_updated',
  'review.checkpoint_created',
  'review.checkpoint_state_changed',
  'review.range_reported',
  'review.findings_triaged',
  'review.finding_resolved',
  'review.coverage_changed',
]

function parseSseData(raw: string): SsePayload | undefined {
  try {
    return JSON.parse(raw) as SsePayload
  } catch {
    return undefined
  }
}

function invalidateAllActiveQueries(queryClient: InvalidationTarget): void {
  void queryClient.invalidateQueries({
    predicate: () => true,
    refetchType: 'active',
  })
}

function invalidateProjectTaskLists(queryClient: InvalidationTarget, projectId?: string): void {
  if (projectId) {
    void queryClient.invalidateQueries({ queryKey: qk.projectTasks(projectId) })
    return
  }
  void queryClient.invalidateQueries({
    predicate: (query) => query.queryKey[0] === 'projects' && query.queryKey[2] === 'tasks',
  })
}

export function routeSsePayload(
  payload: SsePayload,
  queryClient: InvalidationTarget,
  browserEvents: BrowserEvents,
): void {
  const eventType = payload.event_type

  const facts = payload.payload ?? (payload as unknown as Record<string, unknown>)

  if (eventType === 'events.resync_required') {
    invalidateAllActiveQueries(queryClient)
    return
  }

  if (eventType === 'operations.status_changed') {
    void queryClient.invalidateQueries({ queryKey: qk.operationsStatus })
  }

  if (eventType === 'project_hook.run_changed' && typeof facts.project_id === 'string') {
    void queryClient.invalidateQueries({ queryKey: qk.projectHookRuns(facts.project_id) })
  }

  if (eventType === 'task.lifecycle_changed') {
    const taskId = typeof facts.task_id === 'string' ? facts.task_id : payload.entity_id
    void queryClient.invalidateQueries({ queryKey: qk.task(taskId) })
    void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
    void queryClient.invalidateQueries({ queryKey: qk.taskDispatch(taskId) })
    invalidateProjectTaskLists(queryClient)
    void queryClient.invalidateQueries({ queryKey: qk.gates(taskId) })
  }

  if (eventType.startsWith('gate.')) {
    const taskId = typeof facts.task_id === 'string' ? facts.task_id : payload.scope_id
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.task(taskId), exact: true })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.gates(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.workUnits(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDispatch(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordination(taskId), exact: true })
    } else {
      invalidateAllActiveQueries(queryClient)
    }
  }

  if (eventType.startsWith('execution.') && payload.entity_type === 'execution') {
    const taskId = payload.scope_type === 'task' ? payload.scope_id : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.task(taskId), exact: true })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      // qk.task is also the prefix of every Task history query. A worker
      // transition affects the live summary, not every past decision and PR.
      void queryClient.invalidateQueries({ queryKey: qk.executions(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordination(taskId), exact: true })
      void queryClient.invalidateQueries({ queryKey: qk.gates(taskId) })
      if (eventType !== 'execution.started') {
        void queryClient.invalidateQueries({ queryKey: qk.reviewLines(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.reviewExecutions(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.taskArtifacts(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.taskReworkAutomation(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.taskUsage(taskId) })
      }
      void queryClient.invalidateQueries({ queryKey: qk.workUnits(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDispatch(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDiff(taskId) })
      invalidateProjectTaskLists(queryClient)
    }
    void queryClient.invalidateQueries({ queryKey: qk.execution(payload.entity_id) })
  }

  if (eventType.startsWith('validation_run.') || eventType === 'evidence.created') {
    const taskId = payload.scope_type === 'task' ? payload.scope_id : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.validationRuns(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
    } else {
      invalidateAllActiveQueries(queryClient)
    }
  }

  if (eventType.startsWith('project.')) {
    const projectId =
      eventType === 'project.plan_changed'
        ? typeof facts.project_id === 'string'
          ? facts.project_id
          : payload.scope_type === 'project'
            ? (payload.scope_id ?? undefined)
            : undefined
        : payload.entity_id
    if (projectId) {
      void queryClient.invalidateQueries({ queryKey: qk.project(projectId) })
      if (eventType === 'project.plan_changed') {
        void queryClient.invalidateQueries({ queryKey: ['projects', projectId, 'plan'] })
        void queryClient.invalidateQueries({ queryKey: qk.projectTasks(projectId) })
      }
      void queryClient.invalidateQueries({
        queryKey: qk.projectTaskRoleDefaults(projectId),
      })
    } else if (eventType === 'project.plan_changed') {
      invalidateAllActiveQueries(queryClient)
    }
    void queryClient.invalidateQueries({ queryKey: qk.projects })
  }

  if (
    [
      'artifact.created',
      'message.created',
      'handoff.created',
      'handoff.status_changed',
      'proposal.created',
      'proposal.withdrawn',
      'decision.recorded',
    ].includes(eventType)
  ) {
    const taskId = payload.scope_type === 'task' ? payload.scope_id : undefined
    if (taskId) void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
  }

  if (eventType === 'notification.created') {
    void queryClient.invalidateQueries({
      predicate: (query) => String(query.queryKey[0]) === 'notifications',
    })
    browserEvents.dispatch('forge:notification-created', { ...payload, ...facts })
  }

  if (REVIEW_RANGE_EVENTS.includes(eventType)) {
    const taskId =
      typeof facts.task_id === 'string'
        ? facts.task_id
        : payload.scope_type === 'task'
          ? (payload.scope_id ?? undefined)
          : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.reviewPolicy(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.reviewCoverage(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.reviewCheckpoints(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordination(taskId), exact: true })
      void queryClient.invalidateQueries({ queryKey: qk.taskDispatch(taskId) })
      if (
        eventType === 'review.coverage_changed' ||
        eventType === 'review.range_reported' ||
        eventType === 'review.findings_triaged' ||
        eventType === 'review.finding_resolved'
      ) {
        void queryClient.invalidateQueries({ queryKey: qk.reviewFindings(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.taskHumanDecisions(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.taskReworkAutomation(taskId) })
      }
      void queryClient.invalidateQueries({ queryKey: qk.task(taskId), exact: true })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.workUnits(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.gates(taskId) })
    }
  }

  if (
    eventType.startsWith('task.coordination_') ||
    eventType === 'task.repository_set_replanned' ||
    eventType === 'task.review_triaged' ||
    eventType === 'task.autonomy_limits_changed'
  ) {
    const taskId =
      typeof facts.task_id === 'string'
        ? facts.task_id
        : payload.scope_type === 'task'
          ? (payload.scope_id ?? undefined)
          : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: ['task-autonomy-limits', taskId] })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordination(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskQualityRequests(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.task(taskId), exact: true })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDispatch(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.workUnits(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.lifecycleTransitions(taskId) })
      invalidateProjectTaskLists(queryClient)
      void queryClient.invalidateQueries({ queryKey: qk.taskHumanDecisions(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskReworkAutomation(taskId) })
      if (eventType === 'task.review_triaged' || eventType === 'task.repository_set_replanned') {
        void queryClient.invalidateQueries({ queryKey: qk.reviewFindings(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.reviewCoverage(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.reviewCheckpoints(taskId) })
        void queryClient.invalidateQueries({ queryKey: qk.reviewLines(taskId) })
      }
      if (eventType === 'task.autonomy_limits_changed') {
        void queryClient.invalidateQueries({
          predicate: (query) => query.queryKey[0] === 'projects' && query.queryKey[2] === 'plan',
        })
      }
    } else {
      invalidateAllActiveQueries(queryClient)
    }
  }

  if (eventType.startsWith('task.quality_request')) {
    const taskId =
      typeof facts.task_id === 'string'
        ? facts.task_id
        : payload.scope_type === 'task'
          ? (payload.scope_id ?? undefined)
          : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.taskQualityRequests(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordination(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.task(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.workUnits(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDispatch(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.reviewLines(taskId) })
    } else {
      invalidateAllActiveQueries(queryClient)
    }
  }

  if (
    eventType.startsWith('task.pr_feedback_') ||
    eventType.startsWith('task.pr_rework_') ||
    eventType.startsWith('task.pr_action_') ||
    eventType === 'task.pr_followup_proposed'
  ) {
    const taskId =
      typeof facts.task_id === 'string'
        ? facts.task_id
        : payload.scope_type === 'task'
          ? (payload.scope_id ?? undefined)
          : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.taskPrFeedback(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskPrRework(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskPrActions(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskHumanDecisions(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.task(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      invalidateProjectTaskLists(queryClient)
      void queryClient.invalidateQueries({
        predicate: (query) => query.queryKey[0] === 'projects' && query.queryKey[2] === 'plan',
      })
    } else {
      invalidateAllActiveQueries(queryClient)
    }
  }

  if (eventType.startsWith('task.validation_') || eventType.startsWith('task.human_decision_')) {
    const taskId =
      typeof facts.task_id === 'string'
        ? facts.task_id
        : payload.scope_type === 'task'
          ? (payload.scope_id ?? undefined)
          : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.taskValidationCheckRequests(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskValidationComparisons(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskHumanDecisions(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.validationRuns(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.gates(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordination(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.task(taskId) })
    } else {
      invalidateAllActiveQueries(queryClient)
    }
  }

  if (
    eventType === 'task.work_unit_fallback' ||
    eventType === 'task.micro_fix_bounds_exceeded' ||
    eventType === 'task.coordinator_replan_proposed'
  ) {
    const taskId =
      typeof facts.task_id === 'string'
        ? facts.task_id
        : payload.scope_type === 'task'
          ? (payload.scope_id ?? undefined)
          : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.taskFallbackReceipts(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskMicroFixes(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordinatorReplans(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskHumanDecisions(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordination(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.workUnits(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDispatch(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.reviewLines(taskId) })
    } else {
      invalidateAllActiveQueries(queryClient)
    }
  }

  if (eventType.startsWith('task.intervention_')) {
    const taskId =
      typeof facts.task_id === 'string'
        ? facts.task_id
        : payload.scope_type === 'task'
          ? (payload.scope_id ?? undefined)
          : undefined
    if (taskId) {
      void queryClient.invalidateQueries({ queryKey: qk.taskInterventions(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskCoordination(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.task(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDetail(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.taskDispatch(taskId) })
      void queryClient.invalidateQueries({ queryKey: qk.lifecycleTransitions(taskId) })
    } else {
      invalidateAllActiveQueries(queryClient)
    }
  }
}

/** Domain event IDs are immutable; runtime hints without an ID remain live. */
export function createEventDeduplicator(limit = 2048) {
  const seen = new Set<string>()
  return (payload: SsePayload): boolean => {
    if (!payload.event_id) return true
    if (seen.has(payload.event_id)) return false
    seen.add(payload.event_id)
    if (seen.size > limit) seen.delete(seen.values().next().value!)
    return true
  }
}

// Keep browser notifications immediate. Merge overlapping cache invalidations
// from one event burst, including parent keys and predicate invalidations.
export function collectInvalidations(client: QueryClient) {
  const keys = new Map<string, InvalidateQueryFilters>()
  const predicates: InvalidateQueryFilters[] = []
  let timer: ReturnType<typeof setTimeout> | null = null
  const clear = () => {
    if (timer !== null) clearTimeout(timer)
    timer = null
    predicates.length = 0
    keys.clear()
  }
  const flush = () => {
    const filters = [...keys.values(), ...predicates]
    clear()
    void client.invalidateQueries({
      predicate: (query) => filters.some((filter) => matchQuery(filter, query)),
    })
  }
  const target: InvalidationTarget = {
    invalidateQueries: (filter = {}) => {
      if (filter.queryKey && !filter.predicate)
        keys.set(JSON.stringify([filter.queryKey, Boolean(filter.exact)]), filter)
      else predicates.push(filter)
      timer ??= setTimeout(flush, 500)
      return Promise.resolve()
    },
  }
  return { target, clear }
}

export function useSSE(queryClient: QueryClient, accessToken: string | null): void {
  useEffect(() => {
    if (!accessToken) return

    let cancelled = false
    const acceptEvent = createEventDeduplicator()
    const invalidations = collectInvalidations(queryClient)
    const sessionEpoch = useAuthStore.getState().sessionEpoch
    const isCurrentSession = () =>
      !cancelled &&
      useAuthStore.getState().sessionEpoch === sessionEpoch &&
      useAuthStore.getState().accessToken === accessToken
    let source: EventSource | null = null
    let backoffMs = 1000
    let backoffTimer: ReturnType<typeof setTimeout> | null = null

    const handleEvent = (event: MessageEvent<string>) => {
      if (!isCurrentSession()) return
      const payload = parseSseData(event.data)
      if (!payload || !acceptEvent(payload)) return
      routeSsePayload(payload, invalidations.target, {
        dispatch: (name, detail) => {
          window.dispatchEvent(new CustomEvent(name, { detail }))
        },
      })
    }

    const scheduleReconnect = () => {
      if (!isCurrentSession()) return
      backoffTimer = setTimeout(() => {
        if (isCurrentSession()) {
          backoffMs = Math.min(backoffMs * 2, 30_000)
          connect()
        }
      }, backoffMs)
    }

    const connect = () => {
      if (!isCurrentSession()) return
      if (backoffTimer) {
        clearTimeout(backoffTimer)
        backoffTimer = null
      }

      void apiFetch<EventTicketResponse>('/events/ticket', { method: 'POST' })
        .then(({ ticket }) => {
          if (!isCurrentSession()) return
          source = new EventSource(`/api/v1/events?ticket=${encodeURIComponent(ticket)}`)

          // Listen on generic message (unnamed events)
          source.onmessage = handleEvent

          // Also listen on known named event types so we catch both
          const namedEvents: PublicEventType[] = [
            'task.lifecycle_changed',
            'gate.created',
            'gate.policy_revised',
            'gate.evaluated',
            'execution.started',
            'execution.completed',
            'execution.failed',
            'execution.cancelled',
            'execution.stalled',
            'execution.repository_results_recorded',
            'validation_run.started',
            'validation_run.completed',
            'evidence.created',
            'artifact.created',
            'message.created',
            'handoff.created',
            'handoff.status_changed',
            'proposal.created',
            'proposal.withdrawn',
            'decision.recorded',
            'task.coordination_authorized',
            'task.coordination_integration_recovery_changed',
            'task.coordination_revoked',
            'task.coordination_requested',
            'task.coordination_turn_started',
            'task.coordination_request_state_changed',
            'task.coordination_plan_proposed',
            'task.coordination_plan_approved',
            'task.coordination_plan_rejected',
            'task.coordination_plan_materialized',
            'task.review_triaged',
            ...REVIEW_RANGE_EVENTS,
            'task.autonomy_limits_changed',
            'task.quality_requested',
            'task.quality_request_resolved',
            'task.intervention_recorded',
            'task.intervention_state_changed',
            'task.validation_check_requested',
            'task.validation_check_completed',
            'task.validation_comparison_recorded',
            'task.human_decision_requested',
            'task.human_decision_answered',
            'task.human_decision_closed',
            'task.pr_feedback_ingested',
            'task.pr_feedback_triaged',
            'task.pr_rework_superseded',
            'task.pr_rework_resumed',
            'task.pr_rework_converged',
            'task.pr_followup_proposed',
            'task.pr_action_requested',
            'task.pr_action_completed',
            'task.work_unit_fallback',
            'task.micro_fix_bounds_exceeded',
            'task.coordinator_replan_proposed',
            'task.repository_set_replanned',
            'project.created',
            'project.updated',
            'project.deleted',
            'project.paused',
            'project.resumed',
            'project.plan_changed',
            'project_hook.run_changed',
            'notification.created',
            'events.resync_required',
            'operations.status_changed',
          ]
          for (const name of namedEvents) {
            source.addEventListener(name, handleEvent as EventListener)
          }

          source.onerror = () => {
            source?.close()
            scheduleReconnect()
          }

          source.onopen = () => {
            if (!isCurrentSession()) return
            backoffMs = 1000
            // Recover any changes missed between a snapshot and (re)subscription.
            invalidateAllActiveQueries(queryClient)
          }
        })
        .catch(() => {
          scheduleReconnect()
        })
    }

    connect()
    return () => {
      cancelled = true
      invalidations.clear()
      if (backoffTimer) clearTimeout(backoffTimer)
      source?.close()
    }
  }, [queryClient, accessToken])
}
