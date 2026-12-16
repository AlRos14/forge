import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { ReactNode } from 'react'
import type {
  Task,
  TaskCoordinationOverviewResponse,
  TaskCoordinationPlanResponse,
  TaskCoordinationRequestResponse,
  WorkUnitResponse,
} from '@/types/generated'

const mocks = vi.hoisted(() => ({
  state: {
    overview: null as unknown as TaskCoordinationOverviewResponse,
    plan: null as TaskCoordinationPlanResponse | null,
    request: null as TaskCoordinationRequestResponse | null,
    workUnits: [] as WorkUnitResponse[],
    workUnitsState: 'loaded' as 'loaded' | 'loading' | 'error',
  },
  authorize: vi.fn(),
  execute: vi.fn(),
  intervention: vi.fn(),
}))

vi.mock('@/api/hooks', () => ({
  useProjectValidationChecksQuery: () => ({
    data: {
      items: [
        {
          project_id: 'project-1',
          repo_id: 'a',
          state: 'active',
          id: 'version-1',
          version: 1,
          check_key: 'test-proof',
          definition_digest: '1'.repeat(64),
          command: 'run-test',
          timeout_seconds: 30,
        },
      ],
    },
  }),
  useTaskCoordinationQuery: () => ({
    data: mocks.state.overview,
    isLoading: false,
    isError: false,
    refetch: vi.fn(),
  }),
  useTaskCoordinationPlanQuery: () => ({
    data: mocks.state.plan,
    isError: false,
    refetch: vi.fn(),
  }),
  useTaskCoordinationRequestQuery: () => ({
    data: mocks.state.request,
    isError: false,
    refetch: vi.fn(),
  }),
  useTaskWorkUnitsQuery: () => ({
    data: mocks.state.workUnitsState === 'loading' ? undefined : mocks.state.workUnits,
    isError: mocks.state.workUnitsState === 'error',
    refetch: vi.fn(),
  }),
  useTaskReviewFindingsQuery: () => ({
    data: { items: [], next_cursor: null },
    isError: false,
    isFetching: false,
    refetch: vi.fn(),
  }),
  useTaskHumanDecisionsQuery: () => ({
    data: { items: [], next_cursor: null },
    isError: false,
    isFetching: false,
    refetch: vi.fn(),
  }),
  useTaskReworkAutomationQuery: () => ({
    data: { items: [] },
    isError: false,
  }),
  useAuthorizeTaskCoordination: () => ({ isPending: false, mutateAsync: mocks.authorize }),
  useRequestTaskCoordinationTurn: () => ({ isPending: false, mutateAsync: vi.fn() }),
  useCreateTaskIntervention: () => ({
    isPending: false,
    mutateAsync: mocks.intervention,
  }),
  useExecuteTaskCoordinationPlan: () => ({
    isPending: false,
    mutateAsync: mocks.execute,
  }),
  useAgentAvailability: () => ({
    data: { available: true },
    isLoading: false,
    isError: false,
    refetch: vi.fn(),
  }),
}))

vi.mock('@/stores/auth', () => ({
  useAuthStore: (selector: (state: { user: { id: string } }) => unknown) =>
    selector({ user: { id: 'user-1' } }),
}))

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    message: vi.fn(),
  },
}))

vi.mock('@tanstack/react-router', () => ({
  Link: ({
    children,
    to,
    params,
  }: {
    children: ReactNode
    to: string
    params?: Record<string, string>
  }) => (
    <a
      href={Object.entries(params ?? {}).reduce(
        (path, [key, value]) => path.replace(`$${key}`, value),
        to,
      )}
    >
      {children}
    </a>
  ),
}))

vi.mock('@/features/task-roles/ActorIdentity', () => ({
  ActorIdentity: ({ actor }: { actor: { id: string } }) => <span>{actor.id}</span>,
  resolveActorIdentity: (actor: { id: string }) => ({ name: actor.id, context: 'host' }),
}))

vi.mock('./task-interventions-panel', () => ({
  TaskInterventionsPanel: () => <section>Interventions</section>,
}))
vi.mock('./task-autonomy-limits', () => ({
  TaskAutonomyLimitsPanel: () => <section>Autonomy limits</section>,
}))
vi.mock('./task-quality-requests-panel', () => ({
  TaskQualityRequestsPanel: () => <section>Quality requests</section>,
}))
vi.mock('./task-human-decisions-panel', () => ({
  TaskHumanDecisionsPanel: () => <section>Human decisions</section>,
}))
vi.mock('./task-pr-actions-panel', () => ({
  TaskPrActionsPanel: () => <section>PR actions</section>,
}))
vi.mock('./task-pr-feedback-panel', () => ({
  TaskPrFeedbackPanel: () => <section>PR feedback</section>,
}))
vi.mock('./task-coordination-profile-grants', () => ({
  TaskCoordinationProfileGrants: () => <section>Profile grants</section>,
}))
vi.mock('./task-validation-panel', () => ({
  TaskValidationPanel: () => <section>Validation</section>,
}))

import { openTaskControl } from './saved-triage-recovery-panel'
import { TaskCoordinationPanel } from './task-coordination-panel'

function task(): Task {
  return {
    id: 'task-1',
    project_id: 'project-1',
    repo_id: null,
    repositories: [],
    repository_set_revision: 0,
    repository_set_digest: null,
    repository_merge_batches: [],
    parent_task_id: null,
    title: 'Deliver',
    description: null,
    lifecycle: {
      task_id: 'task-1',
      state: 'active',
      version: 2,
      reason_kind: null,
      reason_ref: null,
      created_at: '',
      updated_at: '',
    },
    priority: 0,
    board_position: 0,
    subtask_order: null,
    task_roles: [],
    execution_observability: {},
    workspace: null,
    external_issue_number: null,
    external_issue_url: null,
    version: 4,
    created_at: '',
    updated_at: '',
  } as unknown as Task
}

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
    can_authorize: false,
    can_request: false,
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
    state: 'plan_ready',
    authorization_version: 2,
    objective_digest: 'c'.repeat(64),
    request_digest: 'd'.repeat(64),
    brief: { objective: 'Deliver', constraints: null, acceptance_criteria: [], context: null },
    wake_id: null,
    execution_id: null,
    plan_artifact_id: 'artifact-1',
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

function materialization(
  overrides: Partial<NonNullable<TaskCoordinationPlanResponse['materialization']>> = {},
): NonNullable<TaskCoordinationPlanResponse['materialization']> {
  return {
    id: 'mat-1',
    plan_artifact_id: 'artifact-1',
    plan_digest: 'e'.repeat(64),
    work_unit_ids: ['unit-1'],
    receipt_digest: 'f'.repeat(64),
    created_by: 'user-1',
    created_at: '',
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

function renderPanel() {
  mocks.execute.mockResolvedValue({
    plan: mocks.state.plan,
    request: mocks.state.request,
    materialization: mocks.state.plan?.materialization ?? null,
    replayed: false,
    launch_intent_accepted: true,
    launch_blockers: [],
  })
  mocks.intervention.mockResolvedValue({ state: 'applied' })
  return render(
    <TaskCoordinationPanel
      task={task()}
      agents={[]}
      members={[]}
      daemons={[]}
      onOpenAdvancedWork={vi.fn()}
    />,
  )
}

function expectExecuteBody(overrides: Record<string, unknown> = {}) {
  expect(mocks.execute).toHaveBeenCalledWith({
    taskId: 'task-1',
    artifactId: 'artifact-1',
    body: {
      expected_task_version: 4,
      expected_coordination_version: 2,
      expected_plan_digest: 'e'.repeat(64),
      expected_plan_version: 1,
      expected_request_version: 1,
      idempotency_key: expect.any(String),
      ...overrides,
    },
  })
}

describe('Task coordination plan execution', () => {
  beforeEach(() => {
    mocks.execute.mockReset()
    mocks.intervention.mockReset()
    mocks.state.workUnits = []
    mocks.state.workUnitsState = 'loaded'
  })

  it('does not auto-execute and combines approval with execution for a proposed plan', async () => {
    mocks.state.overview = overview()
    mocks.state.plan = plan()
    mocks.state.request = request()
    renderPanel()

    expect(mocks.execute).not.toHaveBeenCalled()
    expect(screen.getByLabelText('Rejection note (optional)')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Reject proposal' })).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: 'Approve and execute' }))

    await waitFor(() => expect(mocks.execute).toHaveBeenCalledTimes(1))
    expectExecuteBody()
    expect(mocks.intervention).not.toHaveBeenCalled()
  })

  it('executes an approved plan with the exact inspected versions', async () => {
    mocks.state.overview = overview()
    mocks.state.plan = plan({ state: 'approved', version: 3 })
    mocks.state.request = request({ version: 2 })
    renderPanel()

    fireEvent.click(screen.getByRole('button', { name: 'Execute approved plan' }))

    await waitFor(() => expect(mocks.execute).toHaveBeenCalledTimes(1))
    expectExecuteBody({ expected_plan_version: 3, expected_request_version: 2 })
  })

  it('reuses the same plan when only the authorization mode changed', async () => {
    mocks.state.overview = overview({
      mode: 'prepare_and_execute',
      authorization_version: 3,
    })
    mocks.state.plan = plan({ state: 'proposed', authorization_version: 2 })
    mocks.state.request = request({ authorization_version: 2 })
    renderPanel()

    expect(
      screen.getByText(/The Task authorization changed after this plan was prepared/),
    ).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: 'Approve and execute' }))

    await waitFor(() => expect(mocks.execute).toHaveBeenCalledTimes(1))
    expectExecuteBody({ expected_coordination_version: 3 })
  })

  it('guides a proposal without a generic Proposal decision to the replan records', () => {
    mocks.state.overview = overview()
    mocks.state.plan = plan({ proposal_id: null })
    mocks.state.request = request()
    renderPanel()

    expect(screen.getByText(/This proposal has no generic Proposal decision/)).toBeTruthy()
    expect(screen.getAllByText(/coordinator replan records/).length).toBeGreaterThan(0)
    expect(screen.queryByRole('button', { name: 'Approve and execute' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Reject proposal' })).toBeNull()
    expect(mocks.execute).not.toHaveBeenCalled()
    expect(mocks.intervention).not.toHaveBeenCalled()
  })

  it('retries execution preparation for a materialized plan whose launch failed', async () => {
    mocks.state.overview = overview()
    mocks.state.plan = plan({ state: 'materialized', materialization: materialization() })
    mocks.state.request = request({ state: 'materialized' })
    mocks.state.workUnits = [workUnit()]
    renderPanel()

    fireEvent.click(screen.getByRole('button', { name: 'Retry execution preparation' }))

    await waitFor(() => expect(mocks.execute).toHaveBeenCalledTimes(1))
    expectExecuteBody({ expected_plan_version: 1 })
  })

  it.each([
    ['completed Agent work', [workUnit({ status: 'completed' })], 'loaded'],
    ['open Human work', [workUnit({ assigned_actor: { kind: 'human', id: 'user-1' } })], 'loaded'],
    ['open unassigned work', [workUnit({ assigned_actor: null })], 'loaded'],
    ['missing receipt units', [], 'loaded'],
    ['loading unit data', [workUnit()], 'loading'],
    ['errored unit data', [workUnit()], 'error'],
  ] as const)(
    'does not offer retry without a resolved open Agent WorkUnit: %s',
    (_label, units, workUnitsState) => {
      mocks.state.overview = overview()
      mocks.state.plan = plan({ state: 'materialized', materialization: materialization() })
      mocks.state.request = request({ state: 'materialized' })
      mocks.state.workUnits = [...units]
      mocks.state.workUnitsState = workUnitsState
      renderPanel()

      expect(screen.queryByRole('button', { name: 'Retry execution preparation' })).toBeNull()
      expect(mocks.execute).not.toHaveBeenCalled()
    },
  )

  it('keeps cancelled materialized history visible without offering a no-op retry', () => {
    mocks.state.overview = overview({ can_request: true })
    mocks.state.plan = plan({
      state: 'materialized',
      materialization: materialization({ work_unit_ids: ['cancelled-1'] }),
    })
    mocks.state.request = request({ state: 'materialized' })
    mocks.state.workUnits = [workUnit({ id: 'cancelled-1', status: 'cancelled' })]
    renderPanel()

    expect(screen.queryByRole('button', { name: 'Retry execution preparation' })).toBeNull()
    expect(screen.getByText(/Every WorkUnit from this plan is cancelled/)).toBeTruthy()
  })

  it('requires the Task to resume before a proposed plan can be approved and executed', async () => {
    mocks.state.overview = overview({
      dispatch: {
        task_id: 'task-1',
        state: 'paused',
        version: 2,
        requested_by: null,
        reason: null,
        created_at: '',
        updated_at: '',
      },
    })
    mocks.state.plan = plan()
    mocks.state.request = request()
    renderPanel()

    expect(screen.queryByRole('button', { name: 'Approve and execute' })).toBeNull()
    expect(screen.getByRole('button', { name: 'Reject proposal' })).toBeTruthy()
    expect(mocks.execute).not.toHaveBeenCalled()

    fireEvent.click(screen.getByRole('button', { name: 'Resume Task' }))

    await waitFor(() => expect(mocks.intervention).toHaveBeenCalledTimes(1))
    expect(mocks.intervention).toHaveBeenCalledWith({
      taskId: 'task-1',
      body: {
        kind: 'resume',
        expected_task_version: 4,
        expected_coordination_version: 2,
        expected_lifecycle_version: 2,
        instruction: null,
        plan_artifact_id: null,
        decision: null,
        rationale: null,
        reason: 'Resume requested from the guided Task flow',
        brief: null,
        idempotency_key: expect.any(String),
      },
    })
  })

  it.each(['running', 'paused', 'revoked', 'completed'] as const)(
    'hides generic plan execution for a batch-owned proposed plan: %s',
    (batchState) => {
      mocks.state.overview = overview({
        project_plan_batch_scope: {
          batch_id: 'batch-1',
          batch_state: batchState,
          task_state: 'blocked',
          blocker: null,
        },
      })
      mocks.state.plan = plan()
      mocks.state.request = request()
      renderPanel()

      expect(screen.queryByRole('button', { name: 'Approve and execute' })).toBeNull()
      expect(mocks.execute).not.toHaveBeenCalled()
      expect(screen.getByText(/The Project batch owns this plan/)).toBeTruthy()
      expect(screen.getAllByRole('link', { name: 'Open Project plan' }).length).toBeGreaterThan(0)
    },
  )

  it('hides retry for a batch-owned materialized plan', () => {
    mocks.state.overview = overview({
      project_plan_batch_scope: {
        batch_id: 'batch-1',
        batch_state: 'running',
        task_state: 'blocked',
        blocker: null,
      },
    })
    mocks.state.plan = plan({ state: 'materialized', materialization: materialization() })
    mocks.state.request = request({ state: 'materialized' })
    mocks.state.workUnits = [workUnit()]
    renderPanel()

    expect(screen.queryByRole('button', { name: 'Retry execution preparation' })).toBeNull()
    expect(mocks.execute).not.toHaveBeenCalled()
    expect(screen.getByText(/The Project batch owns this plan/)).toBeTruthy()
  })

  it('keeps the initial prepare-plan form available before any plan or typed flow exists', () => {
    mocks.state.overview = overview({ can_request: true })
    mocks.state.plan = null
    mocks.state.request = null
    renderPanel()

    expect(screen.getByText('Prepare a plan from the Task objective')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Prepare plan' })).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Advanced plan preparation' })).toBeNull()
  })

  it('keeps plan approval visible while collapsing an unrelated prepare-plan form', () => {
    mocks.state.overview = overview({ can_request: true })
    mocks.state.plan = plan()
    mocks.state.request = request()
    renderPanel()

    expect(screen.getByRole('button', { name: 'Approve and execute' })).toBeTruthy()
    expect(screen.queryByText('Prepare a plan from the Task objective')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Advanced plan preparation' }))
    expect(screen.getByText('Prepare a plan from the Task objective')).toBeTruthy()
  })

  it('shows a typed Human decision continuation as queued instead of a new plan', () => {
    const resume = request({
      id: 'resume-1',
      kind: 'human_decision_resume',
      state: 'requested',
      resumes_request_id: 'request-0',
      source_subject_id: 'decision-1',
      source_subject_kind: 'human_decision',
      plan_artifact_id: null,
    })
    mocks.state.overview = overview({ can_request: true, latest_request: resume })
    mocks.state.plan = null
    mocks.state.request = resume
    renderPanel()

    expect(screen.getAllByText('Human decision continuation').length).toBeGreaterThan(0)
    expect(screen.getAllByText('Queued').length).toBeGreaterThan(0)
    expect(
      screen.getAllByText(/no coordinator Agent Execution is recorded/i).length,
    ).toBeGreaterThan(0)
    expect(screen.queryByText(/preparing a plan/i)).toBeNull()
    expect(screen.queryByText('Prepare a plan from the Task objective')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Advanced plan preparation' }))
    expect(screen.getByText('Prepare a plan from the Task objective')).toBeTruthy()
  })

  it('does not expose a plan approval while a Human continuation owns the flow', () => {
    const resume = request({
      id: 'resume-1',
      kind: 'human_decision_resume',
      state: 'requested',
      resumes_request_id: 'request-0',
      source_subject_id: 'decision-1',
      source_subject_kind: 'human_decision',
    })
    mocks.state.overview = overview({ can_request: true, latest_request: resume })
    mocks.state.plan = plan()
    mocks.state.request = resume
    renderPanel()

    expect(screen.queryByRole('button', { name: 'Approve and execute' })).toBeNull()
    expect(screen.queryByText('Prepare a plan from the Task objective')).toBeNull()
    expect(screen.getAllByText(/continuation is queued/i).length).toBeGreaterThan(0)
  })

  it.each([
    ['requested' as const, /queued/i, /no coordinator Agent Execution/i],
    ['running' as const, /running/i, /not a queued request/i],
    ['failed' as const, /failed/i, /existing plans, WorkUnits/i],
  ])('distinguishes %s typed continuation from actual Agent Execution', (state, label, detail) => {
    const resume = request({
      id: 'resume-1',
      kind: 'human_decision_resume',
      state,
      resumes_request_id: 'request-0',
      source_subject_id: 'decision-1',
      source_subject_kind: 'human_decision',
      execution_id: state === 'running' ? 'execution-1' : null,
      failure_message: state === 'failed' ? 'provider failed' : null,
    })
    mocks.state.overview = overview({ can_request: false, latest_request: resume })
    mocks.state.plan = null
    mocks.state.request = resume
    renderPanel()

    expect(screen.getAllByText(label).length).toBeGreaterThan(0)
    expect(screen.getAllByText(detail).length).toBeGreaterThan(0)
    expect(screen.queryByText('WorkUnit plan')).toBeNull()
  })

  it('hides generic execution for a stale batch-owned proposed plan', () => {
    mocks.state.overview = overview({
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
    mocks.state.plan = plan()
    mocks.state.request = request()
    renderPanel()

    expect(screen.queryByRole('button', { name: 'Approve and execute' })).toBeNull()
    expect(mocks.execute).not.toHaveBeenCalled()
    expect(screen.getByText(/The Project batch owns this plan/)).toBeTruthy()
  })
  it('checks prerequisites in the nested editor before saving the exact authorization', async () => {
    mocks.state.plan = plan()
    mocks.state.request = request()
    mocks.state.overview = overview({
      can_authorize: true,
      latest_plan: mocks.state.plan,
      latest_request: mocks.state.request,
      envelope: { schema_version: 2, allow_coordinator_replan: true },
    })
    mocks.authorize.mockResolvedValue(mocks.state.overview)
    render(
      <TaskCoordinationPanel
        task={{ ...task(), repo_id: 'a' }}
        agents={[]}
        members={[
          {
            id: 'm',
            user_id: 'user-1',
            role: 'owner',
            display_name: null,
            email: 'owner@example.test',
            created_at: '',
          },
        ]}
        daemons={[]}
        onOpenAdvancedWork={vi.fn()}
      />,
    )
    const editor = document.getElementById('task-check-editor')!
    const section = editor.closest('details')!
    expect(section.open).toBe(false)
    editor.scrollIntoView = vi.fn()
    openTaskControl(editor.id)
    expect(section.open).toBe(true)
    fireEvent.change(editor.querySelector('select')!, { target: { value: 'version-1' } })
    expect(editor.textContent).toContain('run-test')
    const save = screen.getByRole('button', { name: 'Save authorization' })
    expect(save.hasAttribute('disabled')).toBe(true)
    fireEvent.change(editor.querySelector('input')!, { target: { value: 'Reject expired tokens' } })
    const tools = screen.getByPlaceholderText('git,python3')
    const files = screen.getByPlaceholderText('tests/fixtures/example.json')
    fireEvent.change(tools, { target: { value: 'git, python3' } })
    fireEvent.change(files, { target: { value: '../unsafe' } })
    expect(save.hasAttribute('disabled')).toBe(true)
    fireEvent.change(files, { target: { value: 'tests/fixture.json' } })
    expect(save.hasAttribute('disabled')).toBe(false)
    expect(mocks.authorize).not.toHaveBeenCalled()
    fireEvent.click(save)
    await waitFor(() =>
      expect(mocks.authorize).toHaveBeenCalledWith(
        expect.objectContaining({
          body: expect.objectContaining({
            envelope: {
              schema_version: 2,
              allow_coordinator_replan: true,
              validation_checks: [
                {
                  check_key: 'test-proof',
                  definition_id: 'version-1',
                  definition_digest: '1'.repeat(64),
                  criterion: 'Reject expired tokens',
                  required_tools: ['git', 'python3'],
                  required_fixtures: ['tests/fixture.json'],
                  before_review: true,
                  trigger: 'after_integration',
                },
              ],
            },
          }),
        }),
      ),
    )
  })

  it('takes a stale team warning directly to the authorization controls', () => {
    mocks.state.overview = overview({
      can_authorize: true,
      blockers: [
        {
          code: 'coordination.authorization_stale',
          message: 'the Task team changed',
          task_role_id: null,
          actor_ref: null,
        },
      ],
    })
    renderPanel()
    const coordinator = document.getElementById('coordination-coordinator')!
    document.getElementById('task-coordination-authorization')!.scrollIntoView = vi.fn()
    const focus = vi.spyOn(coordinator, 'focus')
    fireEvent.click(screen.getByRole('button', { name: 'Review and save authorization' }))
    expect(focus).toHaveBeenCalled()
    expect(document.getElementById('task-coordination-authorization')).toBeTruthy()
  })
})
