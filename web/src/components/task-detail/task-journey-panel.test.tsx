import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
const recover = vi.hoisted(() => vi.fn())
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  apiFetch: recover,
}))
vi.mock('./coordinator-availability-recovery-panel', () => ({
  CoordinatorAvailabilityRecoveryPanel: () => null,
}))
import type { ComponentProps, ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ExecutionResponse,
  HumanDecisionResponse,
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  ReviewContextResponse,
  ReviewFindingResponse,
  Task,
  TaskCoordinationOverviewResponse,
  TaskCoordinationRequestResponse,
  WorkUnitResponse,
} from '@/types/generated'
import '@/lib/i18n'
import { TaskJourneyPanel } from './task-journey-panel'

const data = vi.hoisted(() => ({
  quality: [] as unknown[],
  interventions: [] as unknown[],
  automation: [] as unknown[],
  findings: [] as unknown[],
  decisions: [] as unknown[],
  automationError: false,
  findingsError: false,
  findingsLoading: false,
  decisionsError: false,
}))

vi.mock('@/api/hooks', () => ({
  useTaskQualityRequestsQuery: () => ({
    data: { items: data.quality },
    isError: false,
    isFetching: false,
  }),
  useTaskInterventionsQuery: () => ({
    data: { items: data.interventions },
    isError: false,
    isFetching: false,
  }),
  useTaskReworkAutomationQuery: () => ({
    data: data.automationError ? undefined : { items: data.automation },
    isError: data.automationError,
    isFetching: false,
    refetch: vi.fn(),
  }),
  useTaskHumanDecisionsQuery: () => ({
    data: data.decisionsError ? undefined : { items: data.decisions },
    isError: data.decisionsError,
    isFetching: false,
    refetch: vi.fn(),
  }),
}))

vi.mock('@tanstack/react-router', () => ({
  Link: ({ children }: { children: ReactNode }) => <a href="#project-team">{children}</a>,
}))

function task(state: Task['lifecycle']['state'] = 'active'): Task {
  return {
    id: 'task-1',
    project_id: 'project-1',
    lifecycle: {
      task_id: 'task-1',
      state,
      version: 1,
      reason_kind: null,
      reason_ref: null,
      created_at: '',
      updated_at: '',
    },
  } as unknown as Task
}

function overview(
  overrides: Partial<TaskCoordinationOverviewResponse> = {},
): TaskCoordinationOverviewResponse {
  return {
    task_id: 'task-1',
    task_version: 1,
    lifecycle: {
      task_id: 'task-1',
      state: 'active',
      version: 1,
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
    authorization_version: 1,
    revoked_at: null,
    revoke_reason: null,
    requested_by: 'user-1',
    coordinator: null,
    team: [],
    team_digest: 'a'.repeat(64),
    envelope: {},
    envelope_digest: 'b'.repeat(64),
    turn_count: 0,
    max_turns: 8,
    quality_request_count: 0,
    max_quality_requests: 8,
    can_authorize: true,
    can_request: false,
    project_plan_batch_scope: null,
    blockers: [],
    latest_request: null,
    latest_plan: null,
    ...overrides,
  } as unknown as TaskCoordinationOverviewResponse
}

function proposedPlan(): NonNullable<TaskCoordinationOverviewResponse['latest_plan']> {
  return {
    artifact_id: 'artifact-1',
    task_id: 'task-1',
    request_id: 'request-1',
    mode: 'proposal',
    state: 'proposed',
    authorization_version: 1,
    task_version: 1,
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
  }
}

function request(): TaskCoordinationRequestResponse {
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
    authorization_version: 1,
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
  }
}

function decision(state: HumanDecisionResponse['state'] = 'open'): HumanDecisionResponse {
  return {
    id: 'decision-1',
    task_id: 'task-1',
    source_kind: 'coordination_request',
    source_id: 'request-1',
    raised_by_execution_id: null,
    authorization_version: 1,
    question: 'Should we continue?',
    options: [],
    recommended_option_id: null,
    recommendation_rationale: null,
    evidence_links: [],
    max_authority_effect: 'none',
    state,
    answered_by_user_id: null,
    answered_option_id: null,
    answer_note: null,
    answered_at: null,
    resumes_request_id: null,
    resume_request_id: null,
    version: 1,
    created_at: '',
    updated_at: '',
  }
}

function renderPanel(overrides: Partial<ComponentProps<typeof TaskJourneyPanel>> = {}) {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <TaskJourneyPanel
        task={task()}
        reviewFindingsQuery={{
          data:
            data.findingsError || data.findingsLoading
              ? undefined
              : { items: data.findings as ReviewFindingResponse[], next_cursor: null },
          isError: data.findingsError,
          isFetching: false,
          refetch: vi.fn(),
        }}
        coordination={overview()}
        dispatch={undefined}
        workUnits={[]}
        workUnitsState="loaded"
        onRetryWorkUnits={vi.fn()}
        reviewLines={[]}
        reviewCheckpoints={[]}
        reviewCheckpointsState="loaded"
        reviewCoverage={[]}
        reviewCoverageState="loaded"
        gates={[]}
        agents={[]}
        members={[]}
        daemons={[]}
        onOpenAdvancedWork={vi.fn()}
        onOpenReview={vi.fn()}
        onOpenResults={vi.fn()}
        {...overrides}
      />
    </QueryClientProvider>,
  )
}

function stalledPanel() {
  const current = overview()
  const actor = { kind: 'agent', id: 'worker' } as const
  current.lifecycle = {
    ...current.lifecycle,
    state: 'blocked',
    reason_kind: 'executor_failed',
    reason_ref: 'stalled',
  }
  current.dispatch.state = 'running'
  current.blockers = [
    {
      code: 'execution.fresh_recovery',
      message: 'Session lost',
      work_unit_id: 'retained',
      actor_ref: actor,
      task_role_id: null,
    },
  ]
  const unit = {
    id: 'retained',
    task_id: current.task_id,
    version: 3,
    title: 'Check retained changes',
    assigned_actor: actor,
    status: 'open',
    readiness: { active_execution_ids: [] },
  } as unknown as WorkUnitResponse
  return {
    coordination: current,
    task: { ...task('blocked'), version: current.task_version, lifecycle: current.lifecycle },
    workUnits: [unit],
  }
}

it('offers a new session for the exact interrupted worker after a server restart', () => {
  const props = stalledPanel()
  props.coordination.lifecycle.reason_kind = 'crash_recovery'
  renderPanel(props)
  expect(screen.getByText('Check retained changes')).toBeTruthy()
  expect(screen.getByRole('button', { name: 'Continue in a new session' })).toBeTruthy()
})

it('offers one new session for the exact stalled attempt without fetching old execution pages', async () => {
  recover
    .mockReset()
    .mockResolvedValue({
      task_id: 'task-1',
      parent_execution_id: 'stalled',
      work_unit_id: 'retained',
    })
  renderPanel(stalledPanel())
  const action = screen.getByRole('button', { name: 'Continue in a new session' })
  fireEvent.click(action)
  fireEvent.click(action)
  await waitFor(() => expect(screen.getByText(/Recovery requests accepted/)).toBeTruthy())
  expect(recover).toHaveBeenCalledTimes(1)
  const [path, init] = recover.mock.calls[0]
  expect(path).toBe('/tasks/task-1/executions/stalled/recovery')
  expect(JSON.parse(init.body)).toEqual({
    work_unit_id: 'retained',
    expected_task_version: 1,
    expected_lifecycle_version: 1,
    expected_work_unit_version: 3,
    idempotency_key: 'ui-recovery-stalled-1-1-3',
  })
})

it('hides fresh recovery for stale task state or a different assigned worker', () => {
  const props = stalledPanel()
  props.task.version += 1
  const stale = renderPanel(props)
  expect(screen.queryByRole('button', { name: 'Continue in a new session' })).toBeNull()
  stale.unmount()
  props.task.version -= 1
  props.workUnits[0].assigned_actor = { kind: 'agent', id: 'replacement' }
  renderPanel(props)
  expect(screen.queryByRole('button', { name: 'Continue in a new session' })).toBeNull()
})

it('keeps the original attempt available after a rejected recovery', async () => {
  recover.mockReset().mockRejectedValue(new Error('Assignment changed'))
  renderPanel(stalledPanel())
  fireEvent.click(screen.getByRole('button', { name: 'Continue in a new session' }))
  await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('Assignment changed'))
  expect(screen.queryByText(/Recovery requests accepted/)).toBeNull()
})

describe('TaskJourneyPanel', () => {
  beforeEach(() => {
    data.quality.length = 0
    data.interventions.length = 0
    data.automation.length = 0
    data.findings.length = 0
    data.decisions.length = 0
    data.automationError = false
    data.findingsError = false
    data.findingsLoading = false
    data.decisionsError = false
  })

  it('makes every outstanding prerequisite visible across reports without repeating a held risk', () => {
    const wait = {
      id: 'design',
      severity: 'P2',
      open: true,
      repo_id: 'infra',
      title: 'Sequence for pools',
      disposition: 'wait_for_design',
    }
    const evidence = { ...wait, disposition: 'wait_for_evidence' }
    data.findings.push(
      wait,
      wait,
      { ...evidence, id: 'keys', title: 'Keys for both pools' },
      { ...evidence, id: 'stack', title: 'Stack status' },
      { ...wait, id: 'old', open: false, title: 'Old prerequisite' },
      { ...wait, id: 'future', disposition: 'defer', severity: 'P3', title: 'Later' },
      { ...wait, id: 'backend-hold', severity: 'P1', repo_id: 'backend', title: 'Held risk' },
    )
    renderPanel({
      canManageReviewInputs: true,
      reviewContext: { entries: [] } as unknown as ReviewContextResponse,
      coordination: overview({
        dispatch: { ...overview().dispatch, state: 'running' },
        review_triage: [
          { retained_hold_finding_ids: ['backend-hold'] } as NonNullable<
            TaskCoordinationOverviewResponse['review_triage']
          >[number],
        ],
      }),
    })
    expect(screen.getByText('What the review needs · 3')).toBeTruthy()
    expect(screen.getByText(/No agents are running/)).toBeTruthy()
    expect(screen.getByText('Sequence for pools')).toBeTruthy()
    expect(screen.getByText('Keys for both pools')).toBeTruthy()
    expect(screen.getByText('Stack status')).toBeTruthy()
    expect(screen.queryByText('Old prerequisite')).toBeNull()
    expect(screen.queryByText('No decision requests pending')).toBeNull()
    expect(screen.getByRole('link', { name: 'See what’s needed' }).getAttribute('href')).toBe(
      '#task-review-inputs',
    )
    expect(screen.getByRole('button', { name: 'Provide input' })).toBeTruthy()
  })

  it('leaves evidence and recorded design with the team even for an owner', () => {
    const design = {
      id: 'design',
      title: 'Pools',
      repo_id: 'infra',
      open: true,
      severity: 'P2',
      disposition: 'wait_for_design',
    }
    data.findings.push(
      design,
      { ...design, id: 'keys', title: 'JWKS', disposition: 'wait_for_evidence' },
      { ...design, id: 'stack', title: 'Stack', disposition: 'wait_for_evidence' },
    )
    renderPanel({
      canManageReviewInputs: true,
      reviewContext: {
        entries: [{ title: '[design] Pools', repo_id: 'infra', content: 'Approved sequence' }],
      } as ReviewContextResponse,
      coordination: overview({ dispatch: { ...overview().dispatch, state: 'running' } }),
    })
    expect(screen.getByText('Design saved · finding still open')).toBeTruthy()
    expect(screen.getByText(/team is responsible for the missing evidence/)).toBeTruthy()
    expect(screen.getByText('No decision requests pending')).toBeTruthy()
    expect(screen.getByText(/Team evidence ·/).textContent).toContain('2')
    expect(screen.queryByText(/Next step · You/i)).toBeNull()
    expect(screen.queryByText('Waiting for a design decision')).toBeNull()
    expect(screen.getByRole('button', { name: 'View saved input and review options' })).toBeTruthy()
  })

  it('does not assign evidence to a manager or invent an active agent', () => {
    data.findings.push({
      id: 'keys',
      title: 'JWKS',
      repo_id: 'infra',
      open: true,
      severity: 'P2',
      disposition: 'wait_for_evidence',
    })
    renderPanel({
      canManageReviewInputs: true,
      coordination: overview({ dispatch: { ...overview().dispatch, state: 'running' } }),
    })
    expect(screen.getByText(/No agents are running/)).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Add evidence (optional)' })).toBeTruthy()
    expect(screen.queryByText(/Next step · You/i)).toBeNull()
    expect(screen.queryByText(/search queued/)).toBeNull()
  })

  it('links the headline to the active evidence search and checks its exact worker', () => {
    const onOpenReview = vi.fn()
    renderPanel({
      onOpenReview,
      coordination: overview({ dispatch: { ...overview().dispatch, state: 'running' } }),
      reviewCheckpoints: [
        {
          id: 'cp',
          repo_id: 'infra',
          state: 'in_review',
          reasons: ['evidence_search'],
          review_work_unit_ids: ['review-unit'],
        } as ReviewCheckpointResponse,
      ],
      reviewCoverage: [
        {
          repo_id: 'infra',
          active_checkpoint_id: 'cp',
          status: 'in_review',
          open_findings: { p0: 0, p1: 0, p2: 2, p3: 0 },
          ranges: [],
          open_finding_ids: [],
        } as unknown as RepoReviewCoverageResponse,
      ],
      workUnits: [
        {
          id: 'review-unit',
          role: 'reviewer',
          status: 'open',
          title: 'Review existing records',
          readiness: { active_execution_ids: ['attempt'] },
        } as unknown as WorkUnitResponse,
      ],
    })
    fireEvent.click(
      screen.getByRole('button', { name: 'The reviewer is checking existing evidence.' }),
    )
    expect(onOpenReview).toHaveBeenCalledWith('cp')
  })

  it('keeps the active human decision ahead of unrelated review context', () => {
    data.decisions.push(decision())
    data.findings.push({
      id: 'keys',
      severity: 'P2',
      open: true,
      repo_id: 'infra',
      title: 'Key evidence',
      disposition: 'wait_for_evidence',
    })
    renderPanel({
      coordination: overview({ dispatch: { ...overview().dispatch, state: 'running' } }),
    })
    expect(screen.getByText('What the review needs · 1')).toBeTruthy()
    expect(screen.queryByText(/No agents are running/)).toBeNull()
  })

  it('shows one concise next step and keeps detailed sections closed', () => {
    renderPanel({
      coordination: overview({ latest_plan: proposedPlan(), latest_request: request() }),
    })

    const status = screen.getByRole('status')
    expect(within(status).getByText(/ready for your review/i)).toBeTruthy()
    expect(screen.queryByText(/Current request/)).toBeNull()

    for (const label of ['Request and evidence', 'Stage details']) {
      expect(screen.getByText(label).closest('details')?.open).toBe(false)
    }
  })

  it('counts repository work from the materialized plan, excluding reviews, corrections and cancelled history', () => {
    const unit = (
      id: string,
      status: 'open' | 'completed' | 'cancelled',
      requiresIntegration = true,
    ) =>
      ({
        id,
        status,
        role: 'implementer',
        progress_kind: ['infra', 'backend', 'delivery', 'old-plan'].includes(id)
          ? 'planned'
          : 'other',
        requires_integration: requiresIntegration,
        assigned_actor: null,
        readiness: { active_execution_ids: [] },
      }) as unknown as WorkUnitResponse
    const plan = {
      ...proposedPlan(),
      state: 'materialized' as const,
      materialization: {
        id: 'receipt',
        plan_artifact_id: 'artifact-1',
        plan_digest: 'digest',
        work_unit_ids: ['infra', 'backend', 'delivery'],
        receipt_digest: 'digest',
        created_by: 'owner',
        created_at: '',
      },
    }
    renderPanel({
      coordination: overview({ latest_plan: plan }),
      workUnits: [
        unit('infra', 'completed'),
        unit('backend', 'open'),
        unit('delivery', 'open', false),
        unit('correction', 'completed'),
        unit('review', 'completed', false),
        unit('old-plan', 'cancelled'),
      ],
    })
    expect(screen.getByText('1 of 2 planned repository items complete')).toBeTruthy()
    expect(screen.getByText('0 active worker executions')).toBeTruthy()
  })

  it('shows repository risk counts while the full ledger is loading', () => {
    data.findingsLoading = true
    const coverage = (repo_id: string, p0: number): RepoReviewCoverageResponse => ({
      repo_id,
      status: 'findings_open',
      revision: 1,
      reason_code: null,
      base_commit: 'base',
      candidate_commit: 'candidate',
      frontier_commit: 'base',
      unreviewed_commits: 0,
      ranges: [],
      open_findings: { p0, p1: 1, p2: p0 ? 3 : 0, p3: 0 },
      open_finding_ids: p0 ? ['critical', 'second'] : ['first'],
      active_checkpoint_id: null,
      snapshot_digest: 'digest',
    })
    renderPanel({ reviewCoverage: [coverage('one', 0), coverage('two', 1)] })
    expect(screen.getByText('Open · P0 × 1 · P1 × 2 · P2 × 3')).toBeTruthy()
    expect(screen.getByText(/Loading review findings/)).toBeTruthy()
    expect(screen.queryByRole('button', { name: /Open findings/ })).toBeNull()
  })

  it('keeps the recorded total even when only open details are loaded', () => {
    renderPanel({
      reviewFindingsQuery: {
        data: {
          items: [{ id: 'one', severity: 'P2', open: true } as ReviewFindingResponse],
          next_cursor: null,
          total_findings: 218,
        },
        isError: false,
        isFetching: false,
        refetch: vi.fn(),
      },
    })
    expect(screen.getByRole('button', { name: /Open findings · 1 of 218/ })).toBeTruthy()
  })

  it('offers an immediate retry on failure without declaring that there are no pending answers', () => {
    const refetch = vi.fn()
    renderPanel({
      reviewFindingsQuery: { data: undefined, isError: true, isFetching: false, refetch },
    })
    expect(screen.getByRole('alert').textContent).toMatch(/could not load open findings/)
    expect(screen.queryByText('No decision requests pending')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Retry open findings' }))
    expect(refetch).toHaveBeenCalledTimes(1)
  })

  it('keeps the entire plan visible when the last plan was a recovery and opens exact work', () => {
    const unit = (id: string, progress_kind: string, status: string = 'completed') =>
      ({
        id,
        title: 'Title ' + id,
        role: 'worker',
        progress_kind,
        status,
        readiness: { active_execution_ids: [], unsatisfied_dependency_ids: [] },
      }) as unknown as WorkUnitResponse
    const onOpenWorkUnit = vi.fn()
    const onOpenReview = vi.fn()
    data.findings = [
      { id: 'one', open: true, severity: 'P2' },
      { id: 'one', open: true, severity: 'P2' },
      { id: 'two', open: false, severity: 'P3' },
    ]
    renderPanel({
      onOpenWorkUnit,
      onOpenReview,
      workUnits: [
        unit('done', 'planned'),
        unit('later', 'planned', 'open'),
        unit('retry', 'recovery'),
        unit('verify', 'review'),
        unit('fix', 'correction'),
        unit('past', 'planned', 'cancelled'),
      ],
    })
    const summary = within(screen.getByRole('region', { name: 'Task progress' }))
    const plan = summary.getByRole('button', { name: /Planned work/ })
    expect(plan.textContent).toContain('1 / 2')
    expect(summary.getByText('Cancelled · 1 excluded')).toBeTruthy()
    fireEvent.click(plan)
    fireEvent.click(summary.getByRole('button', { name: 'Open' }))
    expect(summary.queryByText('Title done')).toBeNull()
    fireEvent.click(summary.getByRole('button', { name: /Title later/ }))
    expect(onOpenWorkUnit).toHaveBeenCalledWith('later')
    fireEvent.click(summary.getByRole('button', { name: /Integration recovery/ }))
    expect(summary.getByText('Title retry')).toBeTruthy()
    fireEvent.click(summary.getByRole('button', { name: /Open findings · 1 of 2/ }))
    expect(onOpenReview).toHaveBeenCalledWith(null, 'review-findings-title')
  })

  it('shows a capture once inside the matching evidence wait and preserves the editor', () => {
    data.findings.push({
      id: 'proof',
      title: 'One dev trace',
      severity: 'P2',
      repo_id: 'infra',
      open: true,
      disposition: 'wait_for_evidence',
    })
    data.decisions.push({
      ...decision('answered'),
      capture_title: 'One dev trace',
      capture_finding_id: 'proof',
      development_capture_scope: 'dev',
      capture_status: 'unverified',
    })
    renderPanel({ canManageReviewInputs: true })
    expect(screen.getByText('One dev trace')).toBeTruthy()
    expect(screen.getByTestId('capture-status').closest('#task-review-inputs')).toBeTruthy()
    expect(screen.getByText('What the review needs · 1')).toBeTruthy()
    expect(screen.getByRole('button', { name: /add sanitized evidence/i })).toBeTruthy()
  })

  it('shows missing evidence on the overview separately from completed work and human actions', () => {
    const onOpenFinding = vi.fn()
    const onOpenResults = vi.fn()
    data.decisions.push({
      ...decision('answered'),
      capture_title: 'One dev trace',
      capture_finding_id: 'finding',
      development_capture_scope: 'dev',
      capture_status: 'unverified',
    })
    data.decisions.push({
      ...decision('answered'),
      id: 'resolved',
      capture_finding_id: 'done',
      development_capture_scope: 'dev',
      capture_status: 'fixed',
    })
    renderPanel({ onOpenFinding, onOpenResults })
    const status = within(screen.getByTestId('capture-status'))
    expect(status.getByText('One dev trace')).toBeTruthy()
    expect(status.getByText(/no verified capture receipt/)).toBeTruthy()
    fireEvent.click(status.getByRole('button', { name: 'Open finding' }))
    expect(onOpenFinding).toHaveBeenCalledWith('finding')
    fireEvent.click(status.getByRole('button', { name: /add sanitized evidence/ }))
    expect(onOpenResults).toHaveBeenCalledOnce()
    expect(screen.queryByText('Review 1 decision')).toBeNull()
  })

  it('links to the open Human decision without repeating its question', () => {
    data.decisions.push(decision('open'))
    renderPanel()

    const link = screen.getByRole('link', { name: 'Review 1 decision' })
    expect(link.getAttribute('href')).toBe('#task-human-decisions')
    expect(screen.queryByText('Should we continue?')).toBeNull()
  })

  it('counts one answer for two findings within the same request', () => {
    const report = '11111111-1111-4111-8111-111111111111'
    const ids = ['22222222-2222-4222-8222-222222222222', '33333333-3333-4333-8333-333333333333']
    data.decisions.push({
      ...decision('open'),
      question: `Choose how to handle the Human-routed findings in ReviewReport ${report}: ${ids.join(' ')}`,
      evidence_links: [{ kind: 'review_report', id: report }],
    })
    renderPanel()
    expect(
      screen.getByRole('link', { name: 'Review 1 decision · 2 findings' }).getAttribute('href'),
    ).toBe('#task-human-decisions')
  })

  it('keeps ongoing independent review visible while a separate answer is open', () => {
    data.decisions.push(decision('open'))
    renderPanel({
      coordination: overview({ dispatch: { ...overview().dispatch, state: 'running' } }),
      workUnits: [
        {
          id: 'review-unit',
          role: 'reviewer',
          progress_kind: 'review',
          status: 'open',
          title: 'Review existing records',
          readiness: { active_execution_ids: ['attempt'] },
        } as unknown as WorkUnitResponse,
      ],
    })
    expect(screen.getByText('Team working · decision pending')).toBeTruthy()
    expect(screen.getByRole('link', { name: 'Review 1 decision' })).toBeTruthy()
    expect(screen.queryByText('Blocked · needs intervention')).toBeNull()
  })

  it('does not treat an answered decision as an open Human decision', () => {
    data.decisions.push(decision('answered'))
    renderPanel()

    expect(screen.queryByRole('link', { name: /Human decision/ })).toBeNull()
  })

  it('deduplicates equivalent blocker reasons and retains exact originals', () => {
    renderPanel({
      coordination: overview({
        blockers: [
          {
            code: 'quality.blocked',
            message: 'Same reason. First technical detail.',
            task_role_id: null,
            actor_ref: null,
          },
          {
            code: 'quality.blocked',
            message: 'Same reason. Second technical detail.',
            task_role_id: null,
            actor_ref: null,
          },
        ],
      }),
    })

    expect(screen.getByText('Blocker evidence (2 records · 1 group)')).toBeTruthy()
    expect(screen.getByText('Same reason. First technical detail.')).toBeTruthy()
    expect(screen.getByText('Same reason. Second technical detail.')).toBeTruthy()
    expect(screen.getByText('Exact blocker records (2)')).toBeTruthy()
    expect(
      screen.getByText('Blocker evidence (2 records · 1 group)').closest('details')?.open,
    ).toBe(false)
  })

  it('keeps loading and error states visible with a retry control', () => {
    const retryWorkUnits = vi.fn()
    renderPanel({ workUnitsState: 'error', onRetryWorkUnits: retryWorkUnits })

    expect(screen.getByRole('alert').textContent).toMatch(
      /Some supporting records could not be loaded/,
    )
    expect(screen.getAllByText('WorkUnits could not be loaded').length).toBeGreaterThan(0)

    fireEvent.click(screen.getByRole('button', { name: 'Retry continuation evidence' }))
    expect(retryWorkUnits).toHaveBeenCalledTimes(1)
  })
  it('surfaces three recovery actions and four waiting dependencies ahead of recorded continuation history', () => {
    const onWork = vi.fn()
    const onRole = vi.fn()
    const completed = (id: string, title: string) =>
      ({
        id,
        title,
        status: 'completed',
        requires_integration: true,
        role: 'implementer',
        assigned_actor: null,
        readiness: { active_execution_ids: [], awaiting_integration: true },
      }) as unknown as WorkUnitResponse
    const blockers = [
      {
        code: 'review.checkpoint.reviewer_unavailable',
        message: 'Configure one eligible reviewer',
        task_role_id: 'reviewer-role',
        actor_ref: null,
      },
      ...['correction-a', 'correction-b'].map((id) => ({
        code: 'integration.conflict',
        message: `WorkUnit ${id} integration conflicted`,
        task_role_id: null,
        actor_ref: null,
      })),
      ...['dependent-a', 'dependent-b', 'dependent-c', 'dependent-d'].map((id) => ({
        code: 'review.checkpoint.pending',
        message: `WorkUnit ${id} waits for checkpoint review`,
        task_role_id: null,
        actor_ref: null,
      })),
    ]
    renderPanel({
      coordination: overview({
        blockers,
        latest_request: { ...request(), kind: 'human_decision_resume', state: 'triaged' },
      }),
      workUnits: [
        completed('correction-a', 'Null claim correction'),
        completed('correction-b', 'RSA correction'),
      ],
      onOpenWorkUnit: onWork,
      onOpenTaskRole: onRole,
    })
    const status = screen.getByRole('status')
    expect(within(status).getByText(/Task is blocked/i)).toBeTruthy()
    expect(within(status).getByText('Blocked · needs intervention')).toBeTruthy()
    const actions = screen.getByRole('region', { name: 'Actions needed to continue' })
    expect(actions.closest('details')).toBeNull()
    expect(within(actions).getByText('Actions needed · 3')).toBeTruthy()
    expect(within(actions).getByText(/Work items waiting for review · 4/)).toBeTruthy()
    expect(within(screen.getByRole('status')).getByText(/No workers running/)).toBeTruthy()
    fireEvent.click(within(actions).getByRole('button', { name: 'Review reviewer assignment' }))
    expect(onRole).toHaveBeenCalledWith('reviewer-role')
    const conflicts = within(actions).getAllByRole('button', {
      name: 'Inspect integration conflict',
    })
    fireEvent.click(conflicts[0])
    fireEvent.click(conflicts[1])
    expect(onWork.mock.calls).toEqual([['correction-a'], ['correction-b']])
    expect(screen.getByText('Blocker evidence (7 records · 3 groups)')).toBeTruthy()
  })
})

it('shows the screenshot review block ahead of queued team recovery and opens its exact checkpoint', () => {
  const onReview = vi.fn()
  const current = overview({
    blockers: [
      {
        code: 'integration.recovery.reviewing',
        message: 'WorkUnit recovery-1 waits for review',
        task_role_id: null,
        actor_ref: null,
      },
      {
        code: 'integration.recovery.queued',
        message: 'WorkUnit original-2 queued',
        task_role_id: null,
        actor_ref: null,
      },
    ],
  })
  current.mode = 'prepare_and_execute'
  current.dispatch.state = 'running'
  renderPanel({
    coordination: current,
    onOpenReview: onReview,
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
        ranges: [],
        open_findings: { p0: 0, p1: 0, p2: 0, p3: 0 },
      } as unknown as RepoReviewCoverageResponse,
    ],
  })
  expect(
    within(screen.getByRole('status')).getByText(/Independent review is blocked/i),
  ).toBeTruthy()
  const actions = screen.getByRole('region', { name: 'Actions needed to continue' })
  expect(within(actions).getByText('Actions needed · 1')).toBeTruthy()
  expect(within(actions).getByText('Team progress · 2')).toBeTruthy()
  expect(
    within(actions).getByText(/Reconciliation integrated; independent review pending/i),
  ).toBeTruthy()
  expect(within(actions).getByText(/Recovery queued/i)).toBeTruthy()
  expect(
    within(actions).queryByText(/orchestrator is handling these integration conflicts/i),
  ).toBeNull()
  fireEvent.click(within(actions).getByRole('button', { name: 'Inspect blocked review' }))
  expect(onReview).toHaveBeenCalledWith('blocked-1')
})

it('separates a previous correction choice from current verification and a transport wait', () => {
  const report = '11111111-1111-4111-8111-111111111111'
  const finding = '22222222-2222-4222-8222-222222222222'
  const source = {
    question: `Choose how to handle the Human-routed findings in ReviewReport ${report}: ${finding}`,
    evidence_links: [{ kind: 'review_report', id: report }],
  }
  data.decisions = [
    { ...decision('answered'), ...source, answered_option_id: 'correct' },
    { ...decision('open'), ...source, id: 'later' },
  ]
  data.findings = [
    {
      id: finding,
      title: 'Provider evidence missing',
      severity: 'P1',
      open: true,
      repo_id: 'repo',
      correction_work_unit_ids: ['correction'],
    },
  ]
  const current = overview({
    authorization_version: 2,
    blockers: [
      {
        code: 'execution.transport_recovery',
        message: 'Same-session retry 3/32',
        actor_ref: null,
        task_role_id: null,
      },
    ],
  })
  current.lifecycle = {
    ...current.lifecycle,
    state: 'blocked',
    reason_kind: 'executor_failed',
    reason_ref: 'failed',
  }
  current.dispatch.state = 'running'
  const onOpenFinding = vi.fn()
  renderPanel({
    coordination: current,
    onOpenFinding,
    workUnits: [
      {
        id: 'correction',
        status: 'completed',
        readiness: { active_execution_ids: [] },
        integrations: [{ repo_id: 'repo', outcome: 'success' }],
      } as unknown as WorkUnitResponse,
    ],
  })
  expect(within(screen.getByRole('status')).getByText('Same-session retry 3/32')).toBeTruthy()
  expect(screen.getByText('No decision requests pending')).toBeTruthy()
  expect(screen.getByText(/Correction previously approved/)).toBeTruthy()
  expect(screen.getByText(/reviewer has yet to confirm closure/)).toBeTruthy()
  expect(screen.queryByText(/Blocked · needs intervention/)).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'View evidence' }))
  expect(onOpenFinding).toHaveBeenCalledWith(finding)
})

it('separates the latest decision from a previous approval and a current hold', () => {
  const report = '11111111-1111-4111-8111-111111111111'
  const id = '22222222-2222-4222-8222-222222222222'
  const source = {
    ...decision('answered'),
    question: `Choose how to handle the Human-routed findings in ReviewReport ${report}: ${id}`,
    evidence_links: [{ kind: 'review_report', id: report }],
  }
  data.decisions = [
    { ...source, answered_option_id: 'keep_open', answered_at: '2026-12-14T23:19:00Z' },
    { ...source, id: 'older', answered_option_id: 'correct', answered_at: '2026-12-14T14:00:00Z' },
  ]
  data.findings = [{ id, title: 'Evidence missing', severity: 'P1', open: true, repo_id: 'repo' }]
  renderPanel({})
  expect(screen.getByText(/Last answer · keep open/)).toBeTruthy()
  expect(screen.queryByText(/Correction previously approved|Acceptance remains blocked/)).toBeNull()
})

it('shows an evidence wait once with its condition, without an unnecessary decision', () => {
  const wait = {
    id: 'proof',
    title: 'Recorded response missing',
    severity: 'P1',
    open: true,
    repo_id: 'repo',
    disposition: 'wait_for_evidence',
    resume_when: 'Review the approved recording for this exact revision.',
  }
  data.findings = [wait, wait]
  const onOpenFinding = vi.fn()
  renderPanel({ onOpenFinding })
  expect(screen.getAllByText('Waiting for evidence')).toHaveLength(1)
  expect(screen.getByText(wait.resume_when)).toBeTruthy()
  expect(screen.queryByText(/Blocked · needs intervention/)).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'View evidence' }))
  expect(onOpenFinding).toHaveBeenCalledWith('proof')
})

it('explains an applicable hold without asking again or hiding the open P1', () => {
  const id = '22222222-2222-4222-8222-222222222222'
  const report = '11111111-1111-4111-8111-111111111111'
  data.decisions = [
    {
      ...decision('superseded'),
      question: `Choose how to handle the Human-routed findings in ReviewReport ${report}: ${id}`,
      evidence_links: [{ kind: 'review_report', id: report }],
    },
  ]
  data.findings = [{ id, title: 'Evidence missing', severity: 'P1', open: true, repo_id: 'repo' }]
  renderPanel({
    coordination: overview({
      review_triage: [
        {
          review_report_artifact_id: report,
          execution_id: 'coordinator',
          disposition: 'human',
          reviewed_repo_id: 'repo',
          retained_hold_finding_ids: [id],
          rationale: 'Await evidence',
          instructions: '',
          review_work_unit_id: null,
          created_at: '',
        },
      ],
    }),
    onOpenFinding: vi.fn(),
  })
  expect(screen.getByText('Evidence missing')).toBeTruthy()
  expect(screen.getByText(/No reply is needed. Acceptance remains blocked/)).toBeTruthy()
  expect(screen.getByText('No decision requests pending')).toBeTruthy()
  expect(screen.getByRole('button', { name: 'View evidence' })).toBeTruthy()
  expect(document.querySelector('a[href="#human-decision-decision-1"]')).toBeNull()
})

it('shows only the active execution model and opens its exact work', () => {
  data.decisions = []
  data.findings = []
  const actor = { kind: 'agent', id: 'worker' }
  const onOpenWorkUnit = vi.fn()
  renderPanel({
    onOpenWorkUnit,
    workUnits: [
      {
        id: 'unit',
        task_id: 'task-1',
        title: 'Fix pagination',
        status: 'open',
        role: 'implementation',
        assigned_actor: actor,
        readiness: { active_execution_ids: ['current'] },
      } as unknown as WorkUnitResponse,
    ],
    executions: ['old', 'current'].map(
      (id) =>
        ({
          id,
          task_id: 'task-1',
          work_unit_id: 'unit',
          actor_ref: actor,
          status: 'running',
          executor_config_snapshot: { model: id === 'current' ? 'current-model' : 'old-model' },
        }) as unknown as ExecutionResponse,
    ),
  })
  fireEvent.click(screen.getByRole('button', { name: /current-model.*Fix pagination/ }))
  expect(screen.queryByText('old-model')).toBeNull()
  expect(onOpenWorkUnit).toHaveBeenCalledWith('unit')
})

it('does not present a missing activity snapshot as an idle recovery or unresolved correction', () => {
  data.decisions = []
  data.findings = [
    {
      id: 'risk',
      title: 'Review evidence',
      open: true,
      severity: 'P1',
      correction_work_unit_ids: ['unit'],
    },
  ]
  const current = overview({
    blockers: [
      {
        code: 'integration.recovery.working',
        message: 'WorkUnit unit recovery',
        actor_ref: null,
        task_role_id: null,
      },
    ],
  })
  current.dispatch.state = 'running'
  renderPanel({ coordination: current, workUnitsState: 'loading' })
  expect(within(screen.getByRole('status')).getByText('Loading team activity…')).toBeTruthy()
  expect(
    screen.queryByText(
      /waiting to start|No workers running|Awaiting resolution|Reconciliation work allocated/,
    ),
  ).toBeNull()
  expect(screen.getByText('Review evidence')).toBeTruthy()
})
