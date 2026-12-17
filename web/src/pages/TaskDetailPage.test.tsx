import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactElement } from 'react'
import { fireEvent, render as rtlRender, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ReactNode } from 'react'
import type { ReviewExecutionResponse } from '@/types/generated'

function render(element: ReactElement) {
  return rtlRender(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      {element}
    </QueryClientProvider>,
  )
}

const pageMocks = vi.hoisted(() => ({
  launch: vi.fn(),
  intervention: vi.fn(),
  gateKind: null as string | null,
  gateScope: 'task',
  gateTask: 'task-1',
  gatePolicyRevision: 2,
  lifecycleState: 'blocked',
  coordination: null as unknown,
  workUnits: [] as Array<{
    id: string
    status: string
    assigned_actor?: { kind: 'agent' | 'human'; id: string } | null
  }>,
  workUnitsState: 'loaded' as 'loaded' | 'loading' | 'error',
  initialDispatchReady: false,
  dispatchState: 'idle' as 'idle' | 'running' | 'paused' | 'cancelled',
  dispatchHasReadyUnit: true,
}))

vi.mock('@/api/hooks', async () => {
  const emptyInfiniteQuery = () => ({
    data: { pages: [] },
    isLoading: false,
    isError: false,
    hasNextPage: false,
    fetchNextPage: vi.fn(),
  })
  const React = await import('react')
  const task = {
    id: 'task-1',
    project_id: 'project-1',
    repo_id: null,
    repositories: [],
    repository_set_revision: 0,
    repository_set_digest: null,
    repository_merge_batches: [],
    parent_task_id: null,
    title: 'Task',
    description: null,
    lifecycle: { task_id: 'task-1', state: 'blocked', version: 2 },
    priority: 0,
    board_position: 0,
    subtask_order: null,
    task_roles: [],
    execution_observability: {},
    workspace: null,
    external_issue_number: null,
    external_issue_url: null,
    version: 3,
    created_at: '',
    updated_at: '',
  }
  const staleDispatch = {
    can_launch: false,
    can_pause: true,
    can_resume: false,
    can_cancel: false,
    blockers: [{ code: 'task_blocked', message: 'blocked', work_unit_id: null }],
    dispatch: { state: 'idle', version: 1 },
    work_units: [],
  }
  const readyDispatch = () => ({
    ...staleDispatch,
    can_launch: true,
    blockers: [],
    dispatch: { state: pageMocks.dispatchState, version: 1 },
    work_units: pageMocks.dispatchHasReadyUnit ? [{ state: 'ready' }] : [],
  })
  const noMutation = { isPending: false, mutateAsync: vi.fn().mockResolvedValue({}) }
  return {
    useProjectQuery: () => ({ data: { owner_id: 'owner-1' } }),
    useMembersQuery: () => ({ data: [], isLoading: false, isError: false }),
    useAgentsInfiniteQuery: () => ({ data: { pages: [] }, isLoading: false, isError: false }),
    useDaemonsQuery: () => ({ data: { items: [] }, isLoading: false, isError: false }),
    useTaskCoordinationQuery: () => ({
      data: pageMocks.coordination,
      isError: false,
      refetch: vi.fn().mockResolvedValue(undefined),
    }),
    useTaskQualityRequestsQuery: () => ({ data: { items: [] }, isError: false }),
    useTaskInterventionsQuery: () => ({ data: { items: [] }, isError: false }),
    useTaskReworkAutomationQuery: () => ({ data: { items: [] }, isError: false }),
    useTaskFallbackReceiptsQuery: emptyInfiniteQuery,
    useTaskMicroFixesQuery: emptyInfiniteQuery,
    useTaskCoordinatorReplansQuery: emptyInfiniteQuery,
    useTaskQuery: () => ({
      data: { ...task, lifecycle: { ...task.lifecycle, state: pageMocks.lifecycleState } },
      isLoading: false,
      isError: false,
      refetch: vi.fn(),
    }),
    useTaskLifecycleTransitionsQuery: () => ({ data: [], isLoading: false }),
    useExecutionsQuery: () => ({ data: { items: [] }, refetch: vi.fn() }),
    useReviewsQuery: () => ({ data: [], isLoading: false }),
    useTaskReviewLinesQuery: () => ({
      data: [],
      isLoading: false,
      isError: false,
      refetch: vi.fn(),
    }),
    useTaskReviewPolicyQuery: () => ({ data: { policy: null } }),
    useTaskReviewCoverageQuery: () => ({
      data: { task_id: 'task-1', review_policy_revision: null, repositories: [] },
      isLoading: false,
      isError: false,
      refetch: vi.fn(),
    }),
    useTaskReviewCheckpointsQuery: () => ({
      data: { items: [], next_cursor: null },
      isLoading: false,
      isError: false,
      refetch: vi.fn(),
    }),
    useValidationsQuery: () => ({ data: [], isLoading: false }),
    useTaskGatesQuery: () => ({
      data: pageMocks.gateKind
        ? [
            {
              gate: {
                id: 'gate-1',
                gate_kind: pageMocks.gateKind,
                scope_kind: pageMocks.gateScope,
                scope_id: pageMocks.gateTask,
                active_policy_revision: pageMocks.gatePolicyRevision,
              },
              active_policy: { revision: pageMocks.gatePolicyRevision },
            },
          ]
        : [],
      isLoading: false,
    }),
    useTaskWorkUnitsQuery: () => ({
      data: pageMocks.workUnitsState === 'loading' ? undefined : pageMocks.workUnits,
      isError: pageMocks.workUnitsState === 'error',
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
    useTaskDispatchQuery: () => {
      const [isReady, setIsReady] = React.useState(pageMocks.initialDispatchReady)
      return {
        data: isReady ? readyDispatch() : staleDispatch,
        refetch: async () => {
          setIsReady(true)
          return { data: readyDispatch() }
        },
      }
    },
    useTransitionTaskLifecycle: () => noMutation,
    useUpdateTask: () => noMutation,
    useEvaluateGate: () => ({
      isPending: false,
      mutateAsync: vi.fn().mockResolvedValue({
        id: 'evaluation-1',
        policy_revision: 2,
        outcome: 'satisfied',
        input_digest: 'exact-input-digest',
        result: { issues: [] },
      }),
    }),
    useLaunchTask: () => ({
      isPending: false,
      mutateAsync: pageMocks.launch.mockResolvedValue({
        admitted_execution_ids: [],
        started_execution_ids: [],
      }),
    }),
    useCreateTaskIntervention: () => ({
      isPending: false,
      mutateAsync: pageMocks.intervention.mockResolvedValue({ state: 'applied' }),
    }),
  }
})

vi.mock('@/components/task-detail/task-autonomy-limits', () => ({
  TaskAutonomyLimitsPanel: () => <section>Coordinator budget action</section>,
}))

vi.mock('@/components/task-detail/task-coordination-panel', () => ({
  TaskCoordinationPanel: ({ showAutonomyLimits = true }: { showAutonomyLimits?: boolean }) => (
    <section data-autonomy-limits={String(showAutonomyLimits)}>Task coordination</section>
  ),
}))

vi.mock('@/components/task-detail/task-human-decisions-panel', () => ({
  TaskHumanDecisionsPanel: () => <section>Human decisions</section>,
}))

vi.mock('@/components/task-detail/task-work-management', () => ({
  TaskWorkManagement: ({ onChanged }: { onChanged: () => Promise<unknown> }) => (
    <button type="button" onClick={() => void onChanged()}>
      Create prepared WorkUnit
    </button>
  ),
}))

vi.mock('@tanstack/react-router', () => ({
  Link: ({ children }: { children: ReactNode }) => <a>{children}</a>,
}))

import { TaskDetailPage, ReviewExecutionCard } from './TaskDetailPage'

afterEach(() => {
  pageMocks.coordination = null
  pageMocks.workUnits = []
  pageMocks.workUnitsState = 'loaded'
  pageMocks.initialDispatchReady = false
  pageMocks.dispatchState = 'idle'
  pageMocks.dispatchHasReadyUnit = true
})

function makeReview(
  actor_ref: ReviewExecutionResponse['execution']['actor_ref'],
  status: ReviewExecutionResponse['execution']['status'] = 'running',
  report: ReviewExecutionResponse['report'] = null,
): ReviewExecutionResponse {
  return {
    execution: {
      id: 'execution-1',
      task_id: 'task-1',
      actor_ref,
      role: 'reviewer',
      status,
      parent_execution_id: null,
      harness_session_id: null,
      prompt: null,
      summary: null,
      logs_path: null,
      before_sha: null,
      after_sha: null,
      error: null,
      stop_reason: null,
      stopped_by: null,
      resume_policy: null,
      stopped_at: null,
      executor_config_snapshot: null,
      workspace_id: null,
      work_unit_id: null,
      work_unit_version: null,
      repository_results: [],
      usage: null,
      account_usage: null,
      created_at: '2026-11-20T00:00:00Z',
      updated_at: '2026-11-20T00:00:00Z',
    },
    report,
  }
}

function renderCard(review: ReviewExecutionResponse) {
  return render(<ReviewExecutionCard review={review} />)
}

function expectTechnicalParagraphContaining(content: string) {
  expect(
    screen.getByText(
      (_, element) => element?.tagName === 'P' && element.textContent?.includes(content) === true,
    ),
  ).toBeTruthy()
}

describe('ReviewExecutionCard authorization', () => {
  it('keeps a running Human Execution as history without a manual submit form', () => {
    renderCard(makeReview({ kind: 'human', id: 'user-1' }))

    expect(screen.getByText('Execution execution-1')).toBeTruthy()
    expect(screen.queryByLabelText('Review summary')).toBeNull()
    expect(
      screen.queryByRole('button', { name: 'Submit ReviewReport for this Execution' }),
    ).toBeNull()
  })

  it('keeps another Human Execution visible as history without a submit action', () => {
    renderCard(makeReview({ kind: 'human', id: 'user-2' }))

    expect(screen.getByText('Execution execution-1')).toBeTruthy()
    fireEvent.click(screen.getByText('Technical references'))
    expectTechnicalParagraphContaining('Actor human:user-2')
    expectTechnicalParagraphContaining('Base none · head none')
    expect(screen.queryByLabelText('Review summary')).toBeNull()
    expect(
      screen.queryByRole('button', { name: 'Submit ReviewReport for this Execution' }),
    ).toBeNull()
  })

  it('never offers Human submission for an Agent Review Execution', () => {
    renderCard(makeReview({ kind: 'agent', id: 'agent-1' }))

    expect(screen.getByText('Execution execution-1')).toBeTruthy()
    fireEvent.click(screen.getByText('Technical references'))
    expectTechnicalParagraphContaining('Actor agent:agent-1')
    expectTechnicalParagraphContaining('Base none · head none')
    expect(
      screen.queryByRole('button', { name: 'Submit ReviewReport for this Execution' }),
    ).toBeNull()
  })

  it('keeps a completed ReviewReport visible without a submit action', () => {
    const report = { id: 'report-1', content: 'Review passed.' } as NonNullable<
      ReviewExecutionResponse['report']
    >
    renderCard(makeReview({ kind: 'human', id: 'user-1' }, 'completed', report))

    expect(screen.getByText('Review passed.')).toBeTruthy()
    expect(screen.queryByLabelText('Review summary')).toBeNull()
    expect(
      screen.queryByRole('button', { name: 'Submit ReviewReport for this Execution' }),
    ).toBeNull()
  })
})

describe('Task WorkUnit preparation and launch', () => {
  it('guides to plan execution instead of Start when the plan is not executed yet', async () => {
    pageMocks.initialDispatchReady = true
    pageMocks.workUnits = [
      {
        id: 'unit-1',
        status: 'open',
        assigned_actor: { kind: 'agent', id: 'agent-1' },
      },
    ]
    pageMocks.coordination = {
      task_version: 3,
      lifecycle: { state: 'active' },
      dispatch: { state: 'idle' },
      authorization_version: 2,
      revoked_at: null,
      blockers: [],
      can_request: true,
      project_plan_batch_scope: null,
      latest_plan: { state: 'proposed', proposal_id: 'proposal-1', materialization: null },
    }
    render(<TaskDetailPage taskId="task-1" initialTab="work" />)

    await screen.findByRole('button', { name: 'Review plan to approve and execute' })
    expect(screen.queryByRole('button', { name: 'Start ready work' })).toBeNull()
  })

  it('does not offer Start when only cancelled WorkUnits remain in history', () => {
    pageMocks.initialDispatchReady = true
    pageMocks.workUnits = [{ id: 'cancelled-1', status: 'cancelled' }]
    render(<TaskDetailPage taskId="task-1" initialTab="work" />)

    expect(screen.getByText(/Only cancelled WorkUnits remain in history/)).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Start ready work' })).toBeNull()
  })

  it.each([
    [
      'open Human work',
      [{ id: 'unit-1', status: 'open', assigned_actor: { kind: 'human' as const, id: 'user-1' } }],
      'loaded' as const,
    ],
    [
      'completed Agent work',
      [
        {
          id: 'unit-1',
          status: 'completed',
          assigned_actor: { kind: 'agent' as const, id: 'agent-1' },
        },
      ],
      'loaded' as const,
    ],
    [
      'open unassigned work',
      [{ id: 'unit-1', status: 'open', assigned_actor: null }],
      'loaded' as const,
    ],
    ['unresolved loading data', [], 'loading' as const],
    ['unresolved errored data', [], 'error' as const],
  ] as const)('does not offer Start for %s', (_label, units, workUnitsState) => {
    pageMocks.initialDispatchReady = true
    pageMocks.workUnits = [...units]
    pageMocks.workUnitsState = workUnitsState
    render(<TaskDetailPage taskId="task-1" initialTab="work" />)

    expect(screen.queryByRole('button', { name: 'Start ready work' })).toBeNull()
  })

  it('does not offer Start for a batch-owned coordination authorization', () => {
    pageMocks.initialDispatchReady = true
    pageMocks.workUnits = [
      {
        id: 'unit-1',
        status: 'open',
        assigned_actor: { kind: 'agent', id: 'agent-1' },
      },
    ]
    pageMocks.coordination = {
      task_version: 3,
      lifecycle: { state: 'active' },
      dispatch: { state: 'idle' },
      authorization_version: 2,
      revoked_at: null,
      blockers: [],
      can_request: false,
      project_plan_batch_scope: {
        batch_id: 'batch-1',
        batch_state: 'running',
        task_state: 'blocked',
        blocker: null,
      },
      latest_plan: null,
    }
    render(<TaskDetailPage taskId="task-1" initialTab="work" />)

    expect(screen.queryByRole('button', { name: 'Start ready work' })).toBeNull()
  })

  it('does not offer Start when dispatch is already running', () => {
    pageMocks.initialDispatchReady = true
    pageMocks.dispatchState = 'running'
    pageMocks.workUnits = [
      {
        id: 'unit-1',
        status: 'open',
        assigned_actor: { kind: 'agent', id: 'agent-1' },
      },
    ]
    render(<TaskDetailPage taskId="task-1" initialTab="work" />)

    expect(screen.queryByRole('button', { name: 'Start ready work' })).toBeNull()
  })

  it('does not offer Start when the dispatch preflight has no ready WorkUnit', () => {
    pageMocks.initialDispatchReady = true
    pageMocks.dispatchHasReadyUnit = false
    pageMocks.workUnits = [
      {
        id: 'unit-1',
        status: 'open',
        assigned_actor: { kind: 'agent', id: 'agent-1' },
      },
    ]
    render(<TaskDetailPage taskId="task-1" initialTab="work" />)

    expect(screen.queryByRole('button', { name: 'Start ready work' })).toBeNull()
  })

  it('keeps WorkUnits loading distinct from an empty Task', () => {
    pageMocks.workUnitsState = 'loading'
    render(<TaskDetailPage taskId="task-1" />)

    expect(screen.getByText('Loading work items…')).toBeTruthy()
    expect(screen.queryByText('No work items prepared')).toBeNull()
    expect(screen.queryByText(/valid empty Task/)).toBeNull()
    expect(screen.queryByText('No completed work item is recorded yet.')).toBeNull()
  })

  it.each(['loading', 'error'] as const)(
    'does not open a fresh setup form while existing WorkUnits are %s',
    (state) => {
      pageMocks.workUnitsState = state
      render(<TaskDetailPage taskId="task-1" initialTab="work" />)
      expect(screen.queryByRole('button', { name: 'Create prepared WorkUnit' })).toBeNull()
      expect(
        screen.getAllByText(
          state === 'loading' ? 'Loading work items…' : 'Work items could not be loaded',
        ).length,
      ).toBeGreaterThan(0)
      if (state === 'error')
        expect(screen.getByRole('button', { name: 'Retry WorkUnits' })).toBeTruthy()
    },
  )

  it('keeps WorkUnit error and retry distinct from an empty Task', () => {
    pageMocks.workUnitsState = 'error'
    render(<TaskDetailPage taskId="task-1" />)

    expect(screen.getByText('Work items could not be loaded')).toBeTruthy()
    fireEvent.click(screen.getByText('Task details and history'))
    expect(screen.getAllByRole('button', { name: 'Retry WorkUnits' }).length).toBeGreaterThan(0)
    expect(screen.queryByText('No work items prepared')).toBeNull()
    expect(screen.queryByText('No completed work item is recorded yet.')).toBeNull()
  })

  it('keeps technical status, full work history and team behind a closed disclosure', () => {
    render(<TaskDetailPage taskId="task-1" />)
    const disclosure = screen.getByText('Task details and history').closest('details')
    expect(disclosure?.open).toBe(false)
    expect(screen.getByText('Work and next step').closest('details')).toBe(disclosure)
    expect(screen.getByText('Task status').closest('details')).toBe(disclosure)
    expect(screen.getByText('Team').closest('details')).toBe(disclosure)
    expect(screen.getByText('Human decisions').closest('details')).toBeNull()
  })

  it.each([
    [false, 1],
    [true, 1],
    [false, 32],
    [true, 32],
  ] as const)(
    'keeps materialized controls focused with stale authorization=%s and used turns=%s',
    (stale, usedTurns) => {
      pageMocks.coordination = {
        task_id: 'task-1',
        task_version: 3,
        lifecycle: { state: 'active' },
        dispatch: { state: 'running' },
        mode: 'prepare_and_execute',
        authorization_version: 2,
        revoked_at: null,
        can_request: false,
        can_authorize: true,
        coordinator: null,
        team: [],
        team_digest: 'team',
        envelope: {},
        envelope_digest: 'envelope',
        turn_count: usedTurns,
        max_turns: 32,
        project_plan_batch_scope: null,
        latest_request: null,
        blockers: stale
          ? [{ code: 'coordination.authorization_stale', message: 'Team changed' }]
          : [],
        latest_plan: {
          state: 'materialized',
          materialization: { work_unit_ids: [] },
          work_units: [],
        },
      }
      render(<TaskDetailPage taskId="task-1" />)
      if (!stale) {
        expect(screen.queryByText('Task coordination')).toBeNull()
        fireEvent.click(screen.getByText('Task details and history'))
      }
      const controls = screen.getByText('Task coordination')
      expect(controls.getAttribute('data-autonomy-limits')).toBe('false')
      expect(screen.queryAllByText('Coordinator budget action')).toHaveLength(1)
      if (stale) expect(controls.closest('details')).toBeNull()
      else
        expect(controls.closest('details')).toBe(
          screen.getByText('Task details and history').closest('details'),
        )
    },
  )

  it('renders the Human decision panel before the plan and coordination history', () => {
    render(<TaskDetailPage taskId="task-1" />)

    const decisions = screen.getByText('Human decisions')
    const coordination = screen.getByText('Task coordination')
    expect(
      decisions.compareDocumentPosition(coordination) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
  })

  it('refreshes dispatch after WorkUnit setup so ready work can be started', async () => {
    pageMocks.launch.mockClear()
    pageMocks.workUnits = [
      {
        id: 'unit-1',
        status: 'open',
        assigned_actor: { kind: 'agent', id: 'agent-1' },
      },
    ]
    render(<TaskDetailPage taskId="task-1" initialTab="work" />)

    expect(screen.queryByRole('button', { name: 'Start ready work' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Create prepared WorkUnit' }))
    const launch = await screen.findByRole('button', { name: 'Start ready work' })
    fireEvent.click(launch)

    await waitFor(() => expect(pageMocks.launch).toHaveBeenCalledTimes(1))
  })

  it('records pause as a versioned Task intervention', async () => {
    render(<TaskDetailPage taskId="task-1" />)

    fireEvent.click(screen.getAllByRole('button', { name: 'Pause new work' })[0]!)
    fireEvent.click((await screen.findAllByRole('button', { name: 'Pause new work' })).at(-1)!)

    await waitFor(() =>
      expect(pageMocks.intervention).toHaveBeenCalledWith({
        taskId: 'task-1',
        body: {
          kind: 'pause',
          expected_task_version: 3,
          expected_coordination_version: null,
          expected_lifecycle_version: 2,
          instruction: null,
          plan_artifact_id: null,
          decision: null,
          rationale: null,
          reason: 'requested from Task detail',
          brief: null,
          idempotency_key: expect.any(String),
        },
      }),
    )
  })
})

describe('Gate integration action authority', () => {
  afterEach(() => {
    pageMocks.gateKind = null
    pageMocks.gateScope = 'task'
    pageMocks.gateTask = 'task-1'
    pageMocks.gatePolicyRevision = 2
    pageMocks.lifecycleState = 'blocked'
  })

  it.each([
    ['merge_readiness', 'task', 'task-1', 2, 'active', true],
    ['review_approval', 'task', 'task-1', 2, 'active', false],
    ['merge_readiness', 'work_unit', 'task-1', 2, 'active', false],
    ['merge_readiness', 'task', 'other-task', 2, 'active', false],
    ['merge_readiness', 'task', 'task-1', 3, 'active', false],
    ['merge_readiness', 'task', 'task-1', 2, 'blocked', false],
    ['merge_readiness', 'task', 'task-1', 2, 'ready', false],
  ] as const)(
    'offers readiness only for an exact supported Gate: %s / %s / %s / %s / %s',
    async (kind, scope, taskId, policyRevision, lifecycle, allowed) => {
      pageMocks.gateKind = kind
      pageMocks.gateScope = scope
      pageMocks.gateTask = taskId
      pageMocks.gatePolicyRevision = policyRevision
      pageMocks.lifecycleState = lifecycle
      render(<TaskDetailPage taskId="task-1" />)
      fireEvent.click(screen.getByRole('button', { name: /Review and integration checks/ }))
      fireEvent.click(screen.getByRole('button', { name: 'Evaluate current inputs' }))
      await screen.findByText('Exact inputs satisfy this check')
      expect(Boolean(screen.queryByRole('button', { name: 'Mark ready for integration' }))).toBe(
        allowed,
      )
    },
  )
})
