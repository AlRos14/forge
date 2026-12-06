import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ApiError } from '@/api/client'
import type {
  HumanDecisionResponse,
  ReviewFindingResponse,
  TaskCoordinationRequestResponse,
  Task,
} from '@/types/generated'
import {
  TaskHumanDecisionCard,
  TaskHumanDecisionsPanel,
  describeDecisionContinuation,
} from './task-human-decisions-panel'

const answer = vi.hoisted(() => ({
  mutateAsync: vi.fn(),
  isPending: false,
  items: [] as HumanDecisionResponse[],
  findings: [] as ReviewFindingResponse[],
  isLoading: false,
  isError: false,
  refetch: vi.fn(),
}))

vi.mock('@/api/hooks', () => ({
  useAnswerHumanDecision: () => answer,
  useTaskHumanDecisionsQuery: () => ({
    data: { items: answer.items },
    isLoading: answer.isLoading,
    isError: answer.isError,
    refetch: answer.refetch,
  }),
  useTaskCoordinationRequestQuery: () => ({
    data: null,
    isLoading: false,
    isError: false,
    isFetching: false,
    refetch: vi.fn(),
  }),
  useTaskReviewFindingsQuery: () => ({
    data: { items: answer.findings },
    isLoading: false,
    isError: false,
  }),
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))

beforeEach(() => {
  answer.items = []
  answer.findings = []
  answer.isLoading = false
  answer.isError = false
  answer.mutateAsync.mockReset()
})

const reviewReportId = '11111111-1111-4111-8111-111111111111'
const reviewFindingId = '22222222-2222-4222-8222-222222222222'

function reviewFinding(overrides: Partial<ReviewFindingResponse> = {}): ReviewFindingResponse {
  return {
    id: reviewFindingId,
    task_id: 'task-1',
    repo_id: 'repo-1',
    range_id: 'range-1',
    report_artifact_id: reviewReportId,
    label: 'F1',
    severity: 'P1',
    title: 'Retry loop drops the final attempt',
    evidence: 'Attempt 3 is discarded.',
    invariant: null,
    anchor_commit: 'a'.repeat(40),
    open: true,
    locations: [],
    disposition: null,
    correction_work_unit_ids: [],
    resolutions: [],
    created_at: '',
    ...overrides,
  }
}

function reviewFindingDecision(
  overrides: Partial<HumanDecisionResponse> = {},
): HumanDecisionResponse {
  return decision({
    question: `Choose how to handle the Human-routed findings in ReviewReport ${reviewReportId}: ${reviewFindingId}`,
    evidence_links: [{ kind: 'review_report', id: reviewReportId, digest: 'f'.repeat(64) }],
    ...overrides,
  })
}

const task = {
  id: 'task-1',
  project_id: 'project-1',
  repo_id: null,
  repositories: [],
  repository_set_revision: 0,
  repository_set_digest: null,
  repository_merge_batches: [],
} as unknown as Task

function decision(overrides: Partial<HumanDecisionResponse> = {}): HumanDecisionResponse {
  return {
    id: 'decision-1',
    task_id: 'task-1',
    source_kind: 'gate_evaluation',
    source_id: 'eval-1',
    raised_by_execution_id: null,
    authorization_version: 1,
    question: 'Ship with the known failure?',
    options: [
      {
        id: 'a',
        label: 'Fix first',
        description: 'Rework',
        consequence: 'Delays',
        authority_effect: 'none',
      },
      {
        id: 'b',
        label: 'Widen scope',
        description: 'More',
        consequence: 'Bigger',
        authority_effect: 'scope',
      },
    ],
    recommended_option_id: 'a',
    recommendation_rationale: 'It is the safest path',
    evidence_links: [{ kind: 'gate_evaluation', id: 'eval-1', digest: null }],
    max_authority_effect: 'scope',
    state: 'open',
    answered_by_user_id: null,
    answered_option_id: null,
    answer_note: null,
    answered_at: null,
    resumes_request_id: null,
    resume_request_id: null,
    version: 3,
    created_at: '',
    updated_at: '',
    ...overrides,
  }
}

function continuationRequest(
  overrides: Partial<TaskCoordinationRequestResponse> = {},
): TaskCoordinationRequestResponse {
  return {
    id: 'resume-1',
    task_id: 'task-1',
    kind: 'human_decision_resume',
    review_report_artifact_id: null,
    review_report_digest: null,
    review_producer_execution_id: null,
    source_subject_kind: 'human_decision',
    source_subject_id: 'decision-1',
    source_subject_digest: 'd'.repeat(64),
    resumes_request_id: 'request-1',
    mode: 'proposal',
    state: 'requested',
    authorization_version: 1,
    objective_digest: 'c'.repeat(64),
    request_digest: 'e'.repeat(64),
    brief: { objective: 'Continue', constraints: null, acceptance_criteria: [], context: null },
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

describe('TaskHumanDecisionCard', () => {
  beforeEach(() => {
    answer.mutateAsync.mockReset()
  })

  it('submits the recommended option with the expected version', async () => {
    answer.mutateAsync.mockResolvedValue({})
    render(<TaskHumanDecisionCard task={task} decision={decision()} canAuthority />)
    expect(screen.getByText('Recommended')).toBeTruthy()
    expect(screen.getByText(/safest path/)).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'Record answer' }))
    await waitFor(() => expect(answer.mutateAsync).toHaveBeenCalled())
    const call = answer.mutateAsync.mock.calls[0][0]
    expect(call.decisionId).toBe('decision-1')
    expect(call.body.expected_version).toBe(3)
    expect(call.body.option_id).toBe('a')
  })

  it('shows a conflict message on 409 instead of a generic failure', async () => {
    answer.mutateAsync.mockRejectedValue(
      new ApiError(
        JSON.stringify({ code: 'human_decision.version_conflict', message: 'stale' }),
        409,
      ),
    )
    render(<TaskHumanDecisionCard task={task} decision={decision()} canAuthority />)
    fireEvent.click(screen.getByRole('button', { name: 'Record answer' }))
    expect((await screen.findByRole('alert')).textContent).toMatch(/changed while you were reading/)
  })

  it('blocks authority options for non owner/admin', () => {
    render(<TaskHumanDecisionCard task={task} decision={decision()} canAuthority={false} />)
    expect(screen.getByText(/Only a Project owner or admin/)).toBeTruthy()
  })

  it('shows the actual answered choice without an answer action', () => {
    render(
      <TaskHumanDecisionCard
        task={task}
        decision={decision({
          state: 'answered',
          answered_option_id: 'b',
          answered_at: '2026-12-06T10:00:00Z',
          answer_note: 'Proceed carefully',
        })}
        canAuthority
      />,
    )
    expect(screen.queryByRole('button', { name: 'Record answer' })).toBeNull()
    expect(screen.getByText('Chosen')).toBeTruthy()
    expect(screen.getAllByText('Widen scope').length).toBeGreaterThan(0)
    expect(screen.getByText(/Proceed carefully/)).toBeTruthy()
    expect(screen.queryByText(/unavailable/i)).toBeNull()
  })

  it.each(['superseded', 'cancelled'] as const)(
    'says no answer was recorded for an unanswered %s decision',
    (state) => {
      render(
        <TaskHumanDecisionCard
          task={task}
          decision={decision({ state, answered_option_id: null })}
          canAuthority
        />,
      )
      expect(screen.getByText('No answer was recorded.')).toBeTruthy()
      expect(screen.queryByText('Chosen')).toBeNull()
      expect(screen.queryByText(/Chosen option is unavailable/)).toBeNull()
      expect(screen.queryByText(/can no longer be answered/i)).toBeNull()
    },
  )

  it.each([
    ['requested' as const, 'Continuation queued', /not preparing a new plan/i],
    ['running' as const, 'Coordinator continuation running', /not merely a queued request/i],
    ['failed' as const, 'Continuation failed', /Existing plan and WorkUnits are preserved/i],
  ])('shows the exact %s continuation state for an answered decision', (state, label, detail) => {
    const answered = decision({
      state: 'answered',
      answered_option_id: 'b',
      resume_request_id: 'resume-1',
    })
    const continuation = describeDecisionContinuation(
      answered,
      continuationRequest({
        state,
        failure_message: state === 'failed' ? 'provider failed' : null,
      }),
    )
    render(
      <TaskHumanDecisionCard
        task={task}
        decision={answered}
        canAuthority
        continuation={continuation}
      />,
    )

    expect(screen.getByText(label)).toBeTruthy()
    expect(screen.getByText(detail)).toBeTruthy()
    expect(screen.getByText('Chosen')).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Record answer' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Approve and execute' })).toBeNull()
  })

  it('gives review-finding questions a readable heading and exact loaded findings', () => {
    answer.findings = [
      reviewFinding(),
      reviewFinding({
        id: '33333333-3333-4333-8333-333333333333',
        report_artifact_id: 'another-report',
        title: 'Unrelated finding',
      }),
    ]
    const structured = reviewFindingDecision()
    render(<TaskHumanDecisionCard task={task} decision={structured} canAuthority />)

    expect(screen.getByText('Review findings need your decision')).toBeTruthy()
    expect(screen.getByText('P1')).toBeTruthy()
    expect(screen.getByText('Retry loop drops the final attempt')).toBeTruthy()
    expect(screen.queryByText('Unrelated finding')).toBeNull()

    const originalQuestion = screen.getByText(structured.question)
    expect(originalQuestion.closest('details')?.open).toBe(false)
    expect(screen.getByText('Technical details')).toBeTruthy()
    expect(screen.getAllByText(reviewReportId)[0].closest('details')?.open).toBe(false)
    expect(screen.getByRole('button', { name: 'Record answer' })).toBeTruthy()
  })

  it('resolves carried-forward findings by exact Task and finding ID, not their original report', () => {
    answer.findings = [
      reviewFinding({
        report_artifact_id: 'earlier-report',
        title: 'Provider capture is still missing',
      }),
      reviewFinding({ task_id: 'other-task', title: 'Wrong Task finding' }),
    ]
    render(<TaskHumanDecisionCard task={task} decision={reviewFindingDecision()} canAuthority />)
    expect(screen.getByText('Provider capture is still missing')).toBeTruthy()
    expect(screen.queryByText('Wrong Task finding')).toBeNull()
  })

  it('keeps historical continuation details collapsed and clearly historical', () => {
    const answered = decision({
      state: 'answered',
      answered_option_id: 'a',
      resume_request_id: 'resume-1',
    })
    const continuation = describeDecisionContinuation(
      answered,
      continuationRequest({ state: 'running' }),
    )
    render(
      <TaskHumanDecisionCard
        task={task}
        decision={answered}
        canAuthority
        continuation={continuation}
      />,
    )

    const summary = screen.getByText(/Continuation after this answer/)
    expect(summary.closest('details')?.open).toBe(false)
    expect(screen.getByText(/Consult the current task state for what happens next/i)).toBeTruthy()
  })

  it('explains Keep them open without claiming a correction or new plan', () => {
    const answered = decision({
      state: 'answered',
      answered_option_id: 'b',
      resume_request_id: 'resume-1',
      options: [
        {
          id: 'a',
          label: 'Create corrections',
          description: 'Create corrections',
          consequence: 'New WorkUnits',
          authority_effect: 'none',
        },
        {
          id: 'b',
          label: 'Keep them open',
          description: 'Leave findings open',
          consequence: 'Open findings continue to block coverage',
          authority_effect: 'none',
        },
      ],
    })
    const continuation = describeDecisionContinuation(
      answered,
      continuationRequest({ state: 'triaged' }),
    )
    render(
      <TaskHumanDecisionCard
        task={task}
        decision={answered}
        canAuthority
        continuation={continuation}
      />,
    )

    expect(screen.getAllByText('Keep them open').length).toBeGreaterThan(0)
    expect(screen.getByText('Continuation recorded')).toBeTruthy()
    expect(screen.getByText(/this answer alone does not create it/i)).toBeTruthy()
    expect(screen.queryByText(/correction WorkUnit was created/i)).toBeNull()
    expect(screen.queryByRole('button', { name: 'Record answer' })).toBeNull()
  })
})

describe('TaskHumanDecisionsPanel', () => {
  it('exposes the primary summary target and preserves custom question wording', () => {
    answer.items = [decision({ question: 'Should we pause the rollout?' })]
    render(<TaskHumanDecisionsPanel task={task} members={[]} />)

    expect(document.getElementById('task-human-decisions')).toBeTruthy()
    expect(screen.getByText('Should we pause the rollout?')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Record answer' })).toBeTruthy()
  })

  it('keeps answered decisions collapsed under the decision history disclosure', () => {
    answer.items = [decision({ state: 'answered', answered_option_id: 'b' })]
    render(<TaskHumanDecisionsPanel task={task} members={[]} />)

    const summary = screen.getByText('Decision history (1)')
    expect((summary.parentElement as HTMLDetailsElement).open).toBe(false)
    fireEvent.click(summary)
    expect((summary.parentElement as HTMLDetailsElement).open).toBe(true)
    expect(screen.getByText('Chosen')).toBeTruthy()
  })

  it('announces loading and offers retry when decisions cannot be loaded', () => {
    answer.isLoading = true
    const loading = render(<TaskHumanDecisionsPanel task={task} members={[]} />)
    expect(screen.getByRole('status').textContent).toMatch(/Loading decisions/)
    loading.unmount()

    answer.isLoading = false
    answer.isError = true
    render(<TaskHumanDecisionsPanel task={task} members={[]} />)
    expect(screen.getByRole('alert').textContent).toMatch(/Decisions could not be loaded/)
    expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy()
  })
})
