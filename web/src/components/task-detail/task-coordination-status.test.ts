import { describe, expect, it } from 'vitest'
import type {
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  TaskCoordinationOverviewResponse,
  TaskCoordinationPlanResponse,
  TaskCoordinationRequestResponse,
  WorkUnitResponse,
} from '@/types/generated'
import {
  canEditTaskCoordinationAuthorization,
  coordinationRecoveryBlockers,
  deriveCoordinationNextAction,
  derivePlanExecutionAction,
  deriveTypedCoordinationProjection,
  hasOpenAgentWorkUnit,
  isQualityBudgetExhausted,
  isTurnBudgetExhausted,
  planExecutionActionLabel,
  readableCoordinationCode,
} from './task-coordination-status'

function overview(
  overrides: Partial<TaskCoordinationOverviewResponse> = {},
): TaskCoordinationOverviewResponse {
  return {
    task_id: 'task-1',
    task_version: 4,
    lifecycle: {
      task_id: 'task-1',
      state: 'active',
      version: 2,
      reason_kind: null,
      reason_ref: null,
      created_at: '',
      updated_at: '',
    },
    dispatch: {
      task_id: 'task-1',
      state: 'idle',
      version: 1,
      requested_by: null,
      reason: null,
      created_at: '',
      updated_at: '',
    },
    mode: 'proposal',
    authorization_version: 2,
    revoked_at: null,
    revoke_reason: null,
    requested_by: 'user-1',
    coordinator: {
      task_role_id: 'role-1',
      role: 'orchestrator',
      actor_ref: { kind: 'agent', id: 'agent-1' },
      display_name: 'Coordinator',
      harness: 'codex',
    },
    team: [
      {
        id: 'role-1',
        role: 'orchestrator',
        display_label: 'Coordinator',
        coordination_mode: 'collaborative',
        capabilities: ['orchestration'],
        configuration: {
          schema_version: 1,
          display_label: 'Coordinator',
          capabilities: ['orchestration'],
          rework: null,
        },
        version: 1,
        members: [
          {
            id: 'member-1',
            actor_ref: { kind: 'agent', id: 'agent-1' },
            display_name: 'Coordinator',
            harness: 'codex',
            status: 'active',
            version: 1,
          },
        ],
      },
    ],
    team_digest: 'a'.repeat(64),
    envelope: {},
    envelope_digest: 'b'.repeat(64),
    turn_count: 1,
    max_turns: 8,
    quality_request_count: 0,
    max_quality_requests: 8,
    can_authorize: true,
    can_request: true,
    project_plan_batch_scope: null,
    blockers: [],
    latest_request: null,
    latest_plan: null,
    ...overrides,
  }
}

function request(
  overrides: Partial<TaskCoordinationRequestResponse> = {},
): TaskCoordinationRequestResponse {
  return {
    id: 'request-1',
    task_id: 'task-1',
    kind: 'work_unit_plan',
    review_report_artifact_id: null,
    review_report_digest: null,
    review_producer_execution_id: null,
    source_subject_kind: null,
    source_subject_id: null,
    source_subject_digest: null,
    resumes_request_id: null,
    mode: 'proposal',
    state: 'requested',
    authorization_version: 2,
    objective_digest: 'c'.repeat(64),
    request_digest: 'd'.repeat(64),
    brief: { objective: 'Deliver', constraints: null, acceptance_criteria: [], context: null },
    wake_id: null,
    execution_id: null,
    plan_artifact_id: null,
    failure_code: null,
    failure_message: null,
    version: 1,
    created_at: '',
    updated_at: '',
    completed_at: null,
    ...overrides,
  }
}

function plan(overrides: Partial<TaskCoordinationPlanResponse> = {}): TaskCoordinationPlanResponse {
  return {
    artifact_id: 'artifact-1',
    task_id: 'task-1',
    request_id: 'request-1',
    mode: 'proposal',
    state: 'proposed',
    authorization_version: 2,
    task_version: 4,
    digest: 'e'.repeat(64),
    team_digest: 'a'.repeat(64),
    envelope_digest: 'b'.repeat(64),
    objective_digest: 'c'.repeat(64),
    work_units: [],
    proposal_id: 'proposal-1',
    decision_id: null,
    materialization: null,
    version: 1,
    created_at: '',
    updated_at: '',
    ...overrides,
  }
}

function workUnit(overrides: Partial<WorkUnitResponse> = {}): WorkUnitResponse {
  return {
    id: 'unit-1',
    task_id: 'task-1',
    repository_ids: [],
    integrations: [],
    parent_work_unit_id: null,
    title: 'Implement',
    scope: 'Scope',
    execution_instructions: null,
    status: 'open',
    role: 'implementer',
    assigned_actor: { kind: 'agent', id: 'agent-1' },
    requires_integration: false,
    provenance: null,
    review_approval_gate_id: null,
    review_approval_line_id: null,
    created_by: { kind: 'human', id: 'user-1' },
    version: 1,
    created_at: '',
    updated_at: '',
    review_subject: null,
    readiness: {
      runnable: false,
      ready_for_allocation: false,
      active_execution_ids: [],
      unsatisfied_dependency_ids: [],
      awaiting_integration: false,
      awaiting_acceptance: false,
      awaiting_review_approval: false,
    },
    ...overrides,
  }
}

function materialization(): NonNullable<TaskCoordinationPlanResponse['materialization']> {
  return {
    id: 'mat-1',
    plan_artifact_id: 'artifact-1',
    plan_digest: 'e'.repeat(64),
    work_unit_ids: ['unit-1'],
    receipt_digest: 'f'.repeat(64),
    created_by: 'user-1',
    created_at: '',
  }
}

describe('coordination next action', () => {
  it('keeps batch authorization edits closed until the batch is revoked or completed', () => {
    for (const batch_state of ['running', 'paused'] as const) {
      expect(
        canEditTaskCoordinationAuthorization(
          overview({
            can_authorize: true,
            project_plan_batch_scope: {
              batch_id: 'batch-1',
              batch_state,
              task_state: 'blocked',
              blocker: null,
            },
          }),
        ),
      ).toBe(false)
    }
    for (const batch_state of ['revoked', 'completed'] as const) {
      expect(
        canEditTaskCoordinationAuthorization(
          overview({
            can_authorize: true,
            project_plan_batch_scope: {
              batch_id: 'batch-1',
              batch_state,
              task_state: 'blocked',
              blocker: null,
            },
          }),
        ),
      ).toBe(true)
    }
  })

  it('shows a proposed plan as the primary action even though the caller may still reauthorize', () => {
    const next = deriveCoordinationNextAction(overview({ can_authorize: true }), null, plan())
    expect(next.kind).toBe('approve')
    expect(next.owner).toBe('You')
  })

  it('does not offer another turn when the global preparation budget is exhausted', () => {
    const value = overview({ turn_count: 8, can_request: true })
    expect(isTurnBudgetExhausted(value)).toBe(true)
    const next = deriveCoordinationNextAction(value, null, null)
    expect(next.kind).toBe('blocked')
    expect(next.summary).toMatch(/limit/i)
  })

  it('routes a batch budget increase through the scheduler instead of a generic turn', () => {
    const next = deriveCoordinationNextAction(
      overview({
        turn_count: 8,
        max_turns: 8,
        can_request: false,
        project_plan_batch_scope: {
          batch_id: 'batch-1',
          batch_state: 'running',
          task_state: 'blocked',
          blocker: 'coordination:coordination.budget_exhausted',
        },
      }),
      null,
      null,
    )
    expect(next.kind).toBe('blocked')
    expect(next.detail).toMatch(/increase max_turns/i)
    expect(next.detail).toMatch(/scheduler retries this Task on its next tick/i)
    expect(next.detail).toMatch(/same batch is running/i)
  })

  it('does not promise a budget retry for a paused batch', () => {
    const next = deriveCoordinationNextAction(
      overview({
        turn_count: 8,
        max_turns: 8,
        can_request: false,
        project_plan_batch_scope: {
          batch_id: 'batch-1',
          batch_state: 'paused',
          task_state: 'blocked',
          blocker: 'coordination:coordination.budget_exhausted',
        },
      }),
      null,
      null,
    )
    expect(next.kind).toBe('blocked')
    expect(next.summary).toMatch(/paused/i)
    expect(next.detail).toMatch(/will not restart/i)
  })

  it('does not promise scheduler progress for a paused or completed batch with another blocker', () => {
    for (const batch_state of ['paused', 'completed'] as const) {
      const next = deriveCoordinationNextAction(
        overview({
          can_request: false,
          project_plan_batch_scope: {
            batch_id: 'batch-1',
            batch_state,
            task_state: 'blocked',
            blocker: 'capacity:project_parallel_limit',
          },
        }),
        null,
        null,
      )
      expect(next.kind).toBe('blocked')
      expect(next.summary).toContain(batch_state)
      expect(next.detail).not.toMatch(/retries on its next tick/i)
    }
  })

  it('does not expose a generic request for a batch-scoped authorization', () => {
    const next = deriveCoordinationNextAction(
      overview({
        can_request: false,
        project_plan_batch_scope: {
          batch_id: 'batch-1',
          batch_state: 'running',
          task_state: 'blocked',
          blocker: 'capacity:project_parallel_limit',
        },
      }),
      null,
      plan({ state: 'rejected' }),
    )
    expect(next.kind).not.toBe('request')
    expect(next.detail).toMatch(/does not accept a generic coordination turn/i)
  })

  it('does not suggest retrying an uncertain batch turn through the generic route', () => {
    const next = deriveCoordinationNextAction(
      overview({
        can_request: false,
        project_plan_batch_scope: {
          batch_id: 'batch-1',
          batch_state: 'running',
          task_state: 'blocked',
          blocker: 'coordination:coordination.start_uncertain',
        },
      }),
      request({ state: 'uncertain' }),
      null,
    )
    expect(next.kind).toBe('blocked')
    expect(next.detail).toMatch(/inspect the exact Task request/i)
    expect(next.detail).toMatch(/do not start a duplicate turn/i)
    expect(next.detail).not.toMatch(/request a new bounded turn/i)
  })

  it('asks a human to reauthorize after revocation without deleting existing work', () => {
    const next = deriveCoordinationNextAction(
      overview({ revoked_at: '2026-11-09T00:00:00Z', can_request: false }),
      null,
      plan({
        state: 'materialized',
        materialization: {
          id: 'mat-1',
          plan_artifact_id: 'artifact-1',
          plan_digest: 'e'.repeat(64),
          work_unit_ids: ['unit-1'],
          receipt_digest: 'f'.repeat(64),
          created_by: 'user-1',
          created_at: '',
        },
      }),
    )
    expect(next.kind).toBe('authorize')
    expect(next.detail).toMatch(/not deleted|preserved/i)
  })

  it('requires reauthorization when the saved team snapshot is stale', () => {
    const next = deriveCoordinationNextAction(
      overview({
        can_authorize: true,
        can_request: true,
        blockers: [
          {
            code: 'coordination.authorization_stale',
            message: 'the Task team changed',
            task_role_id: null,
            actor_ref: null,
          },
        ],
      }),
      null,
      null,
    )
    expect(next.kind).toBe('authorize')
    expect(next.tone).toBe('blocked')
  })

  it('keeps manual planning explicit', () => {
    const next = deriveCoordinationNextAction(
      overview({ mode: 'manual', can_request: false }),
      null,
      null,
    )
    expect(next.kind).toBe('manual')
    expect(next.detail).toMatch(/Advanced work/)
  })

  it('prioritizes resume over materialization when the Task is paused', () => {
    const next = deriveCoordinationNextAction(
      overview({
        dispatch: {
          task_id: 'task-1',
          state: 'paused',
          version: 2,
          requested_by: null,
          reason: null,
          created_at: '',
          updated_at: '',
        },
      }),
      null,
      plan({ state: 'approved' }),
    )
    expect(next.kind).toBe('resume')
  })

  it('keeps a materialized ready-to-merge Task on the exact integration path', () => {
    const next = deriveCoordinationNextAction(
      overview({
        lifecycle: {
          task_id: 'task-1',
          state: 'ready_to_merge',
          version: 4,
          reason_kind: null,
          reason_ref: null,
          created_at: '',
          updated_at: '',
        },
      }),
      null,
      plan({
        state: 'materialized',
        materialization: {
          id: 'mat-1',
          plan_artifact_id: 'artifact-1',
          plan_digest: 'e'.repeat(64),
          work_unit_ids: ['unit-1'],
          receipt_digest: 'f'.repeat(64),
          created_by: 'user-1',
          created_at: '',
        },
      }),
    )
    expect(next.summary).toMatch(/ready for integration/i)
    expect(next.kind).toBe('wait')
    expect(next.owner).toBe('You')
  })

  it('lets ready-to-merge TaskLifecycle outrank review-triage and dispatch state', () => {
    const next = deriveCoordinationNextAction(
      overview({
        lifecycle: {
          task_id: 'task-1',
          state: 'ready_to_merge',
          version: 4,
          reason_kind: null,
          reason_ref: null,
          created_at: '',
          updated_at: '',
        },
        dispatch: {
          task_id: 'task-1',
          state: 'cancelled',
          version: 2,
          requested_by: null,
          reason: null,
          created_at: '',
          updated_at: '',
        },
      }),
      request({ kind: 'review_findings', state: 'triaged' }),
      null,
    )

    expect(next.summary).toMatch(/ready for integration/i)
    expect(next.kind).toBe('wait')
  })

  it('lets TaskLifecycle done outrank a cancelled dispatch intent', () => {
    const next = deriveCoordinationNextAction(
      overview({
        lifecycle: {
          task_id: 'task-1',
          state: 'done',
          version: 5,
          reason_kind: null,
          reason_ref: null,
          created_at: '',
          updated_at: '',
        },
        dispatch: {
          task_id: 'task-1',
          state: 'cancelled',
          version: 2,
          requested_by: null,
          reason: null,
          created_at: '',
          updated_at: '',
        },
      }),
      request({ kind: 'review_findings', state: 'triaged' }),
      null,
    )

    expect(next.kind).toBe('done')
    expect(next.owner).toBe('Nobody')
  })

  it('does not retry an uncertain provider outcome', () => {
    const next = deriveCoordinationNextAction(
      overview({ can_request: false }),
      request({ state: 'uncertain' }),
      null,
    )
    expect(next.kind).toBe('blocked')
    expect(next.detail).toMatch(/will not repeat/i)
  })

  it('keeps approval and execution as the proposed-plan next action', () => {
    const value = plan()
    expect(derivePlanExecutionAction(overview(), value)).toBe('approve')
    expect(planExecutionActionLabel('approve')).toBe('Approve and execute')
    const next = deriveCoordinationNextAction(overview(), request({ state: 'plan_ready' }), value)
    expect(next.kind).toBe('approve')
    expect(next.detail).toMatch(/approve and execute/i)
    expect(next.detail).toMatch(/Human-assigned work stays pending/i)
  })

  it('executes an approved plan without asking for a separate materialization step', () => {
    const value = plan({ state: 'approved' })
    expect(derivePlanExecutionAction(overview(), value)).toBe('execute')
    expect(planExecutionActionLabel('execute')).toBe('Execute approved plan')
    const next = deriveCoordinationNextAction(overview(), request({ state: 'plan_ready' }), value)
    expect(next.kind).toBe('materialize')
    expect(next.summary).toMatch(/approved plan is ready to execute/i)
    expect(next.detail).toMatch(/normal Task dispatch/i)
  })

  it('reuses the exact proposed plan when only the authorization mode changed', () => {
    const value = plan({ authorization_version: 1 })
    const currentAuthorization = overview({
      mode: 'prepare_and_execute',
      authorization_version: 2,
    })
    expect(derivePlanExecutionAction(currentAuthorization, value)).toBe('approve')
    expect(
      deriveCoordinationNextAction(
        currentAuthorization,
        request({ state: 'plan_ready', authorization_version: 1 }),
        value,
      ).kind,
    ).toBe('approve')
  })

  it('offers a retry for a materialized plan whose normal launch did not start', () => {
    const value = plan({ state: 'materialized', materialization: materialization() })
    const units = [workUnit()]
    expect(derivePlanExecutionAction(overview(), value, units, 'loaded')).toBe('retry')
    expect(planExecutionActionLabel('retry')).toBe('Retry execution preparation')
    const next = deriveCoordinationNextAction(
      overview(),
      request({ state: 'materialized' }),
      value,
      {
        workUnits: units,
        workUnitsState: 'loaded',
      },
    )
    expect(next.kind).toBe('materialize')
    expect(next.summary).toMatch(/did not start the dispatcher/i)
    expect(next.detail).toMatch(/reuses its WorkUnits/i)
  })

  it.each([
    ['completed Agent work', [workUnit({ status: 'completed' })], 'loaded'],
    ['open Human work', [workUnit({ assigned_actor: { kind: 'human', id: 'user-1' } })], 'loaded'],
    ['open unassigned work', [workUnit({ assigned_actor: null })], 'loaded'],
    ['cancelled work', [workUnit({ status: 'cancelled' })], 'loaded'],
    ['missing receipt units', [], 'loaded'],
    ['loading unit data', [workUnit()], 'loading'],
    ['errored unit data', [workUnit()], 'error'],
  ] as const)(
    'suppresses retry without a resolved open Agent WorkUnit: %s',
    (_label, units, workUnitsState) => {
      const value = plan({ state: 'materialized', materialization: materialization() })
      expect(derivePlanExecutionAction(overview(), value, [...units], workUnitsState)).toBeNull()
      const next = deriveCoordinationNextAction(
        overview(),
        request({ state: 'materialized' }),
        value,
        { workUnits: [...units], workUnitsState },
      )
      expect(next.kind).not.toBe('materialize')
      expect(next.summary).not.toMatch(/did not start the dispatcher/i)
    },
  )

  it('requires an open Agent WorkUnit for direct Start availability', () => {
    expect(hasOpenAgentWorkUnit([workUnit()], 'loaded')).toBe(true)
    expect(hasOpenAgentWorkUnit([workUnit({ status: 'completed' })], 'loaded')).toBe(false)
    expect(
      hasOpenAgentWorkUnit(
        [workUnit({ assigned_actor: { kind: 'human', id: 'user-1' } })],
        'loaded',
      ),
    ).toBe(false)
    expect(hasOpenAgentWorkUnit([workUnit({ assigned_actor: null })], 'loaded')).toBe(false)
    expect(hasOpenAgentWorkUnit([workUnit()], 'loading')).toBe(false)
    expect(hasOpenAgentWorkUnit([workUnit()], 'error')).toBe(false)
  })

  it.each(['running', 'paused', 'revoked', 'completed'] as const)(
    'never exposes generic plan execution for a batch-owned authorization: %s',
    (batchState) => {
      const batchOverview = overview({
        project_plan_batch_scope: {
          batch_id: 'batch-1',
          batch_state: batchState,
          task_state: 'blocked',
          blocker: null,
        },
      })
      const proposed = plan()
      const approved = plan({ state: 'approved' })
      const materialized = plan({
        state: 'materialized',
        materialization: materialization(),
      })
      const units = [workUnit()]

      expect(derivePlanExecutionAction(batchOverview, proposed)).toBeNull()
      expect(derivePlanExecutionAction(batchOverview, approved)).toBeNull()
      expect(derivePlanExecutionAction(batchOverview, materialized, units, 'loaded')).toBeNull()

      const proposedNext = deriveCoordinationNextAction(
        batchOverview,
        request({ state: 'plan_ready' }),
        proposed,
      )
      expect(proposedNext.kind).not.toBe('approve')
      expect(proposedNext.summary + proposedNext.detail).toMatch(/Project batch/i)

      const materializedNext = deriveCoordinationNextAction(
        batchOverview,
        request({ state: 'materialized' }),
        materialized,
        { workUnits: units, workUnitsState: 'loaded' },
      )
      expect(materializedNext.kind).not.toBe('materialize')
      expect(materializedNext.summary + materializedNext.detail).toMatch(/Project batch/i)
    },
  )

  it('keeps a stale batch-owned plan on the exact authorization repair path', () => {
    const value = overview({
      project_plan_batch_scope: {
        batch_id: 'batch-1',
        batch_state: 'running',
        task_state: 'blocked',
        blocker: null,
      },
      blockers: [
        {
          code: 'coordination.authorization_stale',
          message: 'the Task team changed',
          task_role_id: null,
          actor_ref: null,
        },
      ],
    })
    expect(derivePlanExecutionAction(value, plan())).toBeNull()
    const next = deriveCoordinationNextAction(value, request({ state: 'plan_ready' }), plan())
    expect(next.kind).toBe('authorize')
    expect(next.kind).not.toBe('approve')
  })

  it('keeps cancelled history from looking complete before or after materialization', () => {
    const cancelledUnits = [workUnit({ id: 'cancelled-1', status: 'cancelled' })]
    const approved = plan({ state: 'approved' })
    expect(derivePlanExecutionAction(overview(), approved, cancelledUnits, 'loaded')).toBe(
      'execute',
    )
    expect(
      deriveCoordinationNextAction(overview(), request({ state: 'plan_ready' }), approved, {
        workUnits: cancelledUnits,
        workUnitsState: 'loaded',
      }).kind,
    ).toBe('materialize')

    const materialized = plan({
      state: 'materialized',
      materialization: { ...materialization(), work_unit_ids: ['cancelled-1'] },
    })
    expect(derivePlanExecutionAction(overview(), materialized, cancelledUnits, 'loaded')).toBeNull()
    const next = deriveCoordinationNextAction(
      overview({ can_request: true }),
      request({ state: 'materialized' }),
      materialized,
      { workUnits: cancelledUnits, workUnitsState: 'loaded' },
    )
    expect(next.kind).toBe('request')
    expect(next.summary).toMatch(/no current WorkUnit/i)
    expect(next.detail).toMatch(/cancelled/i)
  })

  it('requires resume before approving a proposed plan while paused', () => {
    const next = deriveCoordinationNextAction(
      overview({
        dispatch: {
          task_id: 'task-1',
          state: 'paused',
          version: 2,
          requested_by: null,
          reason: null,
          created_at: '',
          updated_at: '',
        },
      }),
      request({ state: 'plan_ready' }),
      plan(),
    )
    expect(next.kind).toBe('resume')
    expect(next.detail).toMatch(/Resume the Task before approving and executing/i)
    expect(
      derivePlanExecutionAction(
        overview({
          dispatch: {
            task_id: 'task-1',
            state: 'paused',
            version: 2,
            requested_by: null,
            reason: null,
            created_at: '',
            updated_at: '',
          },
        }),
        plan(),
      ),
    ).toBeNull()
  })

  it('keeps Human-assigned materialized work pending instead of retrying a launch', () => {
    const value = plan({ state: 'materialized', materialization: materialization() })
    const units = [workUnit({ assigned_actor: { kind: 'human', id: 'user-1' } })]
    expect(derivePlanExecutionAction(overview(), value, units, 'loaded')).toBeNull()
    const next = deriveCoordinationNextAction(
      overview(),
      request({ state: 'materialized' }),
      value,
      {
        workUnits: units,
        workUnitsState: 'loaded',
      },
    )
    expect(next.kind).toBe('wait')
    expect(next.summary).toMatch(/Human work is waiting/i)
  })

  it('shows the exact prerequisite checkpoint instead of asking for more preparation', () => {
    const message = 'WorkUnit backend waits for identity-iam-boundary at integrated head abc123.'
    const next = deriveCoordinationNextAction(
      overview({
        blockers: [
          { code: 'review.checkpoint.pending', message, task_role_id: null, actor_ref: null },
        ],
      }),
      request({ state: 'materialized' }),
      plan({ state: 'materialized', materialization: materialization() }),
      { workUnits: [workUnit()], workUnitsState: 'loaded' },
    )
    expect(next.kind).toBe('wait')
    expect(next.owner).toBe('Forge review')
    expect(next.detail).toBe(message)
    expect(readableCoordinationCode('review.checkpoint.pending', message)).toBe(message)
  })

  it('shows completed work waiting for integration instead of a dispatcher wait', () => {
    const message =
      'WorkUnit unit-1 is complete and requires integration, but waiting for its first integration attempt.'
    const next = deriveCoordinationNextAction(
      overview({
        blockers: [
          {
            code: 'integration.pending',
            message,
            task_role_id: null,
            actor_ref: null,
          },
        ],
      }),
      request({ state: 'materialized' }),
      plan({ state: 'materialized', materialization: materialization() }),
      {
        workUnits: [
          workUnit({
            status: 'completed',
            requires_integration: true,
            readiness: { ...workUnit().readiness, awaiting_integration: true },
          }),
        ],
        workUnitsState: 'loaded',
      },
    )
    expect(next.kind).toBe('wait')
    expect(next.owner).toMatch(/integration/i)
    expect(next.summary).toMatch(/waiting for integration/i)
    expect(next.detail).toContain(message)
    expect(next.detail).toMatch(/no open WorkUnit currently records an active Execution/i)
  })

  it('does not call integration waiting when other WorkUnits are executing', () => {
    const message =
      'WorkUnit unit-1 is complete and requires integration, but waiting for its first integration attempt.'
    const next = deriveCoordinationNextAction(
      overview({
        blockers: [
          {
            code: 'integration.pending',
            message,
            task_role_id: null,
            actor_ref: null,
          },
        ],
      }),
      request({ state: 'materialized' }),
      plan({ state: 'materialized', materialization: materialization() }),
      {
        workUnits: [
          workUnit({
            id: 'completed-unit',
            status: 'completed',
            requires_integration: true,
            readiness: { ...workUnit().readiness, awaiting_integration: true },
          }),
          workUnit({
            id: 'running-unit',
            readiness: { ...workUnit().readiness, active_execution_ids: ['execution-1'] },
          }),
        ],
        workUnitsState: 'loaded',
      },
    )
    expect(next.kind).toBe('wait')
    expect(next.tone).toBe('info')
    expect(next.summary).toMatch(/Agent work is running/)
    expect(next.detail).toMatch(/1 WorkUnit currently record an active Execution/)
    expect(next.summary).not.toMatch(/waiting for integration/i)
  })

  it('asks for resume before claiming pending integration is progressing', () => {
    const message =
      'WorkUnit unit-1 is complete and requires integration, but waiting for its first integration attempt.'
    const next = deriveCoordinationNextAction(
      overview({
        dispatch: {
          task_id: 'task-1',
          state: 'paused',
          version: 2,
          requested_by: null,
          reason: null,
          created_at: '',
          updated_at: '',
        },
        blockers: [{ code: 'integration.pending', message, task_role_id: null, actor_ref: null }],
      }),
      request({ state: 'materialized' }),
      plan({ state: 'materialized', materialization: materialization() }),
    )
    expect(next.kind).toBe('resume')
    expect(next.owner).toBe('You')
    expect(next.summary).toMatch(/paused/i)
    expect(next.detail).toMatch(/Resume this Task/)
    expect(next.detail).toContain(message)
    expect(next.summary).not.toMatch(/Forge integration/)
  })

  it('reports the lifecycle block before a running integration wait', () => {
    const message = 'WorkUnit unit-1 completed and its integration is running.'
    const next = deriveCoordinationNextAction(
      overview({
        lifecycle: {
          task_id: 'task-1',
          state: 'blocked',
          version: 3,
          reason_kind: 'execution_failed',
          reason_ref: 'execution-1',
          created_at: '',
          updated_at: '',
        },
        blockers: [{ code: 'integration.running', message, task_role_id: null, actor_ref: null }],
      }),
      request({ state: 'materialized' }),
      plan({ state: 'materialized', materialization: materialization() }),
    )
    expect(next.kind).toBe('blocked')
    expect(next.summary).toMatch(/lifecycle is blocked/i)
    expect(next.detail).toMatch(/execution failed/i)
    expect(next.detail).toMatch(/execution-1/)
    expect(next.detail).toContain(message)
    expect(next.summary).not.toMatch(/Integration is in progress/)
  })

  it('keeps an exact integration conflict visible while dispatch is paused', () => {
    const message = 'WorkUnit unit-1 completed but its latest integration attempt conflicted.'
    const next = deriveCoordinationNextAction(
      overview({
        dispatch: {
          task_id: 'task-1',
          state: 'paused',
          version: 2,
          requested_by: null,
          reason: null,
          created_at: '',
          updated_at: '',
        },
        blockers: [{ code: 'integration.conflict', message, task_role_id: null, actor_ref: null }],
      }),
      request({ state: 'materialized' }),
      plan({ state: 'materialized', materialization: materialization() }),
    )
    expect(next.kind).toBe('blocked')
    expect(next.summary).toMatch(/integration needs attention/i)
    expect(next.detail).toBe(message)
  })

  it('turns an integration conflict into a blocked next action with the exact cause', () => {
    const message = 'WorkUnit unit-1 completed but its latest integration attempt conflicted.'
    const next = deriveCoordinationNextAction(
      overview({
        blockers: [
          {
            code: 'integration.conflict',
            message,
            task_role_id: null,
            actor_ref: null,
          },
        ],
      }),
      request({ state: 'materialized' }),
      plan({ state: 'materialized', materialization: materialization() }),
    )
    expect(next.kind).toBe('blocked')
    expect(next.tone).toBe('blocked')
    expect(next.summary).toMatch(/integration needs attention/i)
    expect(next.detail).toBe(message)
  })

  it('surfaces an unresolved coordinator failure with its exact durable error', () => {
    const message =
      'Coordinator wake wake-1 failed: invalid operation: Proposal must name a protected action.'
    const next = deriveCoordinationNextAction(
      overview({
        blockers: [
          {
            code: 'coordination.orchestrator_failure',
            message,
            task_role_id: 'role-1',
            actor_ref: { kind: 'agent', id: 'agent-1' },
          },
        ],
      }),
      null,
      null,
    )
    expect(next.kind).toBe('blocked')
    expect(next.summary).toMatch(/coordinator turn failed/i)
    expect(next.detail).toContain(message)
    expect(next.detail).toMatch(/durable progress clears/i)
  })

  it('renders readable codes and quality budget state', () => {
    expect(readableCoordinationCode('coordination.paused')).toMatch(/paused/i)
    expect(
      readableCoordinationCode('coordination.orchestrator_failure', 'exact wake failure'),
    ).toBe('exact wake failure')
    expect(isQualityBudgetExhausted(overview({ quality_request_count: 8 }))).toBe(true)
  })

  it('keeps a plan without a generic Proposal on its exact Human decision path', () => {
    const value = plan({ proposal_id: null })
    expect(derivePlanExecutionAction(overview(), value)).toBeNull()
    const next = deriveCoordinationNextAction(
      overview(),
      request({ state: 'awaiting_approval' }),
      value,
    )
    expect(next.kind).toBe('blocked')
    expect(next.detail).toMatch(/linked Human decision/)
  })

  it.each([
    ['requested' as const, /queued/i, /no coordinator Agent Execution/i],
    ['running' as const, /continuing/i, /coordinator Agent Execution is running/i],
    ['failed' as const, /failed/i, /exact recorded failure/i],
  ])(
    'labels a %s Human decision continuation without claiming a new plan',
    (state, summary, detail) => {
      const resume = request({
        kind: 'human_decision_resume',
        state,
        resumes_request_id: 'request-0',
        execution_id: state === 'running' ? 'execution-1' : null,
        failure_message: state === 'failed' ? 'provider failed' : null,
      })
      const projection = deriveTypedCoordinationProjection(overview(), resume)
      expect(projection?.kindLabel).toBe('Human decision continuation')
      expect(projection?.action.summary).toMatch(summary)
      expect(projection?.action.detail).toMatch(detail)
      expect(`${projection?.action.summary} ${projection?.action.detail}`).not.toMatch(
        /preparing a plan/i,
      )

      const next = deriveCoordinationNextAction(overview(), resume, null)
      expect(next.summary).toBe(projection?.action.summary)
      expect(next.kind).toBe(state === 'failed' ? 'blocked' : 'wait')
    },
  )

  it('does not offer generic plan execution while a typed continuation owns the flow', () => {
    const resume = request({ kind: 'human_decision_resume', state: 'requested' })
    expect(
      derivePlanExecutionAction(overview({ latest_request: resume }), plan({ state: 'proposed' })),
    ).toBeNull()
  })
})

it('shows actual running work after a Human continuation completes, with no inferred start', () => {
  const unit = workUnit()
  unit.readiness!.active_execution_ids = ['execution-1']
  const resumed = request({ kind: 'human_decision_resume', state: 'triaged' })
  const running = deriveCoordinationNextAction(overview(), resumed, null, {
    workUnits: [unit],
    workUnitsState: 'loaded',
  })
  expect(running.summary).toBe('The team is working.')
  const loading = deriveCoordinationNextAction(overview(), resumed, null, {
    workUnits: [unit],
    workUnitsState: 'loading',
  })
  expect(loading.summary).not.toBe('The team is working.')
  unit.readiness!.active_execution_ids = []
  const idle = deriveCoordinationNextAction(overview(), resumed, null, {
    workUnits: [unit],
    workUnitsState: 'loaded',
  })
  expect(idle.summary).not.toBe('The team is working.')
})

it.each(['human_decision_resume', 'validation_findings', 'external_feedback'] as const)(
  'shows current blockers ahead of a recorded %s continuation',
  (kind) => {
    const resumed = request({ kind, state: 'triaged' })
    const current = overview({
      blockers: [
        {
          code: 'review.checkpoint.reviewer_unavailable',
          message: 'Configure one eligible reviewer',
          task_role_id: 'reviewer-role',
          actor_ref: null,
        },
        {
          code: 'integration.conflict',
          message: 'WorkUnit unit-1 integration conflicted',
          task_role_id: null,
          actor_ref: null,
        },
      ],
    })
    const next = deriveCoordinationNextAction(current, resumed, null, {
      workUnits: [],
      workUnitsState: 'loaded',
    })
    expect(next.kind).toBe('blocked')
    expect(next.tone).toBe('blocked')
    expect(next.owner).toBe('You')
    expect(next.summary).toMatch(/blocked.*attention/i)
    expect(next.summary).not.toMatch(/continuation is recorded/i)
  },
)

it('keeps ongoing work visible while a completed continuation also has blockers', () => {
  const unit = workUnit()
  unit.readiness!.active_execution_ids = ['execution-1']
  const next = deriveCoordinationNextAction(
    overview({
      blockers: [
        {
          code: 'integration.conflict',
          message: 'Another result conflicted',
          task_role_id: null,
          actor_ref: null,
        },
      ],
    }),
    request({ kind: 'human_decision_resume', state: 'triaged' }),
    null,
    { workUnits: [unit], workUnitsState: 'loaded' },
  )
  expect(next.kind).toBe('blocked')
  expect(next.summary).toMatch(/work is running with blockers/i)
  expect(next.owner).toBe('Team and You')
})

it('keeps a paused completed continuation waiting for Human resume', () => {
  const current = overview()
  current.dispatch.state = 'paused'
  const next = deriveCoordinationNextAction(
    current,
    request({ kind: 'human_decision_resume', state: 'triaged' }),
    null,
  )
  expect(next.kind).toBe('resume')
  expect(next.owner).toBe('You')
})

it('shows actual review waiting after a completed Human continuation, rather than its historical disposition', () => {
  const next = deriveCoordinationNextAction(
    overview({
      blockers: [
        {
          code: 'review.checkpoint.pending',
          message: 'A prerequisite checkpoint is waiting',
          task_role_id: null,
          actor_ref: null,
        },
      ],
    }),
    request({ kind: 'human_decision_resume', state: 'triaged' }),
    null,
    { workUnits: [], workUnitsState: 'loaded' },
  )
  expect(next.summary).toMatch(/Waiting for the prerequisite checkpoint review/)
  expect(next.owner).toBe('Forge review')
})

it('keeps orchestrated integration recovery with Forge instead of asking the Human again', () => {
  const current = overview({
    blockers: [
      {
        code: 'integration.recovery.reviewing',
        message: 'WorkUnit recovery-1 recovers integration of original-1: reviewing.',
        task_role_id: null,
        actor_ref: null,
      },
    ],
  })
  current.dispatch.state = 'running'
  current.mode = 'prepare_and_execute'
  const next = deriveCoordinationNextAction(current, request({ state: 'materialized' }), null)
  expect(next.owner).toBe('Forge')
  expect(next.kind).toBe('wait')
  expect(next.summary).toMatch(/waiting for independent review/i)
})

it('does not hide reviewer eligibility behind orchestrated integration recovery', () => {
  const next = deriveCoordinationNextAction(
    overview({
      blockers: [
        {
          code: 'integration.recovery.reviewing',
          message: 'WorkUnit recovery-1 reconciliation.',
          task_role_id: null,
          actor_ref: null,
        },
        {
          code: 'review.checkpoint.reviewer_unavailable',
          message: 'Configure an eligible reviewer',
          task_role_id: 'reviewer',
          actor_ref: null,
        },
      ],
    }),
    request({ state: 'materialized' }),
    null,
  )
  expect(next.owner).toBe('You')
})

it('prioritizes persisted blocked review evidence even when reviewer configuration is currently valid', () => {
  const current = overview({
    blockers: [
      {
        code: 'integration.recovery.reviewing',
        message: 'WorkUnit recovery-1 waits for review',
        task_role_id: null,
        actor_ref: null,
      },
    ],
  })
  current.mode = 'prepare_and_execute'
  current.dispatch.state = 'running'
  const next = deriveCoordinationNextAction(current, request({ state: 'materialized' }), null, {
    reviewCheckpoints: [
      {
        id: 'blocked-1',
        repo_id: 'repo-1',
        head_commit: 'head',
        state: 'blocked',
        created_at: '2026-12-14',
        blocked_code: 'review.checkpoint.reviewer_unavailable',
      } as ReviewCheckpointResponse,
    ],
    reviewCoverage: [
      {
        repo_id: 'repo-1',
        status: 'blocked',
        candidate_commit: 'head',
        reason_code: 'review.checkpoint.reviewer_unavailable',
      } as RepoReviewCoverageResponse,
    ],
  })
  expect(next.owner).toBe('You')
  expect(next.kind).toBe('blocked')
  expect(next.summary).toMatch(/independent review is blocked/i)
  expect(next.detail).toMatch(/retry control/i)
  expect(next.summary).not.toMatch(/recovering integration conflicts/i)
})

it('claims active independent review only for the exact checkpoint with a running reviewer Execution', () => {
  const current = overview({
    blockers: [
      {
        code: 'integration.recovery.reviewing',
        message: 'WorkUnit recovery-1 waits for review',
        task_role_id: null,
        actor_ref: null,
      },
    ],
  })
  current.mode = 'prepare_and_execute'
  current.dispatch.state = 'running'
  const context = {
    workUnits: [
      workUnit({ id: 'recovery-1', status: 'completed', repository_ids: ['repo-1'] }),
      workUnit({
        id: 'review-1',
        repository_ids: ['repo-1'],
        readiness: { active_execution_ids: ['exec-1'] } as WorkUnitResponse['readiness'],
      }),
    ],
    reviewCoverage: [
      {
        repo_id: 'repo-1',
        candidate_commit: 'head',
        status: 'in_review',
      } as RepoReviewCoverageResponse,
    ],
    reviewCheckpoints: [
      {
        id: 'reviewing-1',
        repo_id: 'repo-1',
        head_commit: 'head',
        created_at: '2026-12-14',
        state: 'in_review',
        review_work_unit_ids: ['review-1'],
      } as ReviewCheckpointResponse,
    ],
  }
  expect(deriveCoordinationNextAction(current, null, null, context).summary).toMatch(
    /independent review is running/i,
  )
  expect(
    coordinationRecoveryBlockers(
      current,
      context.workUnits,
      context.reviewCheckpoints,
      context.reviewCoverage,
    )[0],
  ).toMatchObject({ target: 'review', checkpointId: 'reviewing-1', isRunning: true })
  context.reviewCheckpoints[0].head_commit = 'older-head'
  expect(deriveCoordinationNextAction(current, null, null, context).summary).toMatch(
    /waiting for independent review/i,
  )
  context.reviewCheckpoints[0].repo_id = 'unrelated-repository'
  expect(deriveCoordinationNextAction(current, null, null, context).summary).toMatch(
    /waiting for independent review/i,
  )
})

it('groups recovered results only when they share the exact current checkpoint', () => {
  const current = overview({
    blockers: ['first', 'second'].map((id) => ({
      code: 'integration.recovery.reviewing',
      message: `WorkUnit ${id} waits for review`,
      task_role_id: null,
      actor_ref: null,
    })),
  })
  const units = ['first', 'second'].map((id) =>
    workUnit({ id, title: id, repository_ids: ['repo-1'] }),
  )
  const checkpoints = [
    {
      id: 'shared',
      repo_id: 'repo-1',
      head_commit: 'head',
      state: 'in_review',
      created_at: '2026-12-14',
      review_work_unit_ids: [],
    },
  ] as unknown as ReviewCheckpointResponse[]
  const coverage = [{ repo_id: 'repo-1', candidate_commit: 'head' }] as RepoReviewCoverageResponse[]
  expect(coordinationRecoveryBlockers(current, units, checkpoints, coverage)).toMatchObject([
    {
      checkpointId: 'shared',
      coveredResults: ['first', 'second'],
      summary: 'One independent review is pending for 2 recovered results',
    },
  ])
  units[1].repository_ids = ['repo-2']
  expect(coordinationRecoveryBlockers(current, units, checkpoints, coverage)).toHaveLength(2)
})

it('does not hide an older failed Human continuation behind other running recovery work', () => {
  const current = overview({
    blockers: [
      {
        code: 'coordination.human_continuation_failed',
        message: 'An earlier answer failed to apply',
        task_role_id: null,
        actor_ref: null,
      },
      {
        code: 'integration.recovery.reviewing',
        message: 'WorkUnit first waits for review',
        task_role_id: null,
        actor_ref: null,
      },
    ],
  })
  current.mode = 'prepare_and_execute'
  current.dispatch.state = 'running'
  expect(
    deriveCoordinationNextAction(
      current,
      request({ state: 'triaged', kind: 'review_findings' }),
      null,
    ).summary,
  ).toMatch(/answer is recorded, but its continuation failed/i)
  expect(coordinationRecoveryBlockers(current)[0].target).toBe('decision')
})

it('keeps one shared current review visible after it returns findings', () => {
  const current = overview({
    blockers: ['first', 'second'].map((id) => ({
      code: 'integration.recovery.reviewing',
      message: `WorkUnit ${id} waits for review`,
      task_role_id: null,
      actor_ref: null,
    })),
  })
  const units = ['first', 'second'].map((id) =>
    workUnit({ id, title: id, repository_ids: ['repo-1'] }),
  )
  const checkpoints = [
    {
      id: 'shared',
      repo_id: 'repo-1',
      head_commit: 'head',
      state: 'reviewed',
      created_at: '2026-12-14',
      review_work_unit_ids: [],
    },
  ] as unknown as ReviewCheckpointResponse[]
  const coverage = [
    { repo_id: 'repo-1', candidate_commit: 'head', status: 'findings_open' },
  ] as RepoReviewCoverageResponse[]
  const cards = coordinationRecoveryBlockers(current, units, checkpoints, coverage)
  expect(cards).toHaveLength(1)
  expect(cards[0]).toMatchObject({
    checkpointId: 'shared',
    reviewStage: 'findings',
    isRunning: false,
  })
  expect(cards[0].summary).toMatch(/returned findings for 2 recovered results/)
})

it('prioritizes actual failure retry exhaustion over review history and coordinator turns', () => {
  const current = overview({
    blockers: [
      {
        code: 'coordination.failure_retry_exhausted',
        message: 'The failure circuit is exhausted',
        task_role_id: null,
        actor_ref: null,
      },
    ],
  })
  current.mode = 'prepare_and_execute'
  current.dispatch.state = 'running'
  expect(
    deriveCoordinationNextAction(
      current,
      request({ kind: 'human_decision_resume', state: 'triaged' }),
      null,
    ).summary,
  ).toMatch(/blocked by its failure retry budget/)
  expect(coordinationRecoveryBlockers(current)[0].target).toBe('retry')
})
