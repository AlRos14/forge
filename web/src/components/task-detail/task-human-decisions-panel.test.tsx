import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ApiError } from '@/api/client'
import type {
  HumanDecisionResponse,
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
}))

vi.mock('@/api/hooks', () => ({
  useAnswerHumanDecision: () => answer,
  useTaskHumanDecisionsQuery: () => ({
    data: { items: answer.items },
    isLoading: false,
    isError: false,
  }),
  useTaskCoordinationRequestQuery: () => ({
    data: null,
    isLoading: false,
    isError: false,
    isFetching: false,
    refetch: vi.fn(),
  }),
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))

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

  it('shows the answered state without an answer action', () => {
    render(
      <TaskHumanDecisionCard
        task={task}
        decision={decision({ state: 'answered', answered_option_id: 'a' })}
        canAuthority
      />,
    )
    expect(screen.queryByRole('button', { name: 'Record answer' })).toBeNull()
    expect(screen.getByText('Chosen')).toBeTruthy()
  })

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

it('keeps answered decisions collapsed so current work stays above the history', () => {
  answer.items = [decision({ state: 'answered', answered_option_id: 'b' })]
  render(<TaskHumanDecisionsPanel task={task} members={[]} />)
  const summary = screen.getByText(/Decision recorded/)
  expect((summary.parentElement as HTMLDetailsElement).open).toBe(false)
  fireEvent.click(summary)
  expect((summary.parentElement as HTMLDetailsElement).open).toBe(true)
  expect(screen.getByText('Chosen')).toBeTruthy()
  answer.items = []
})
