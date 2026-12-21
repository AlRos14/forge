import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ApiError } from '@/api/client'
import type {
  HumanDecisionResponse,
  ReviewFindingResponse,
  TaskCoordinationRequestResponse,
  TaskReviewTriageResponse,
  Task,
} from '@/types/generated'
import {
  TaskHumanDecisionCard,
  TaskHumanDecisionsPanel,
  describeDecisionContinuation,
} from './task-human-decisions-panel'

const lookup = vi.hoisted(() => vi.fn())
const probe = vi.hoisted(() => vi.fn())
vi.mock('./capture-readiness', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./capture-readiness')>()),
  checkCaptureReadiness: probe,
}))

const answer = vi.hoisted(() => ({
  mutateAsync: vi.fn(),
  isPending: false,
  items: [] as HumanDecisionResponse[],
  findings: [] as ReviewFindingResponse[],
  findingsLoading: false,
  findingsError: false,
  isLoading: false,
  isError: false,
  refetch: vi.fn(),
  coordination: null as {
    authorization_version?: number
    review_triage?: TaskReviewTriageResponse[]
  } | null,
  coordinationRequest: null as TaskCoordinationRequestResponse | null,
}))

vi.mock('@/api/hooks', () => ({
  useAnswerHumanDecision: () => answer,
  useTaskHumanDecisionsQuery: () => ({
    data: { items: answer.items },
    isLoading: answer.isLoading,
    isError: answer.isError,
    refetch: answer.refetch,
  }),
  useTaskCoordinationQuery: () => ({
    data: answer.coordination,
    isError: false,
    isFetching: false,
    refetch: vi.fn(),
  }),
  useTaskCoordinationRequestQuery: (_taskId: string, id: string | null) => {
    if (id) lookup(id)
    return {
      data: id ? answer.coordinationRequest : null,
      isLoading: false,
      isError: false,
      isFetching: false,
      refetch: vi.fn(),
    }
  },
  useTaskReviewFindingsQuery: () => ({
    data: { items: answer.findings },
    isLoading: answer.findingsLoading,
    isError: answer.findingsError,
    refetch: vi.fn(),
  }),
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))

beforeEach(() => {
  lookup.mockReset()
  answer.items = []
  answer.findings = []
  answer.findingsLoading = false
  answer.findingsError = false
  answer.isLoading = false
  answer.isError = false
  answer.coordination = null
  answer.coordinationRequest = null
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

function reviewTriage(overrides: Partial<TaskReviewTriageResponse> = {}): TaskReviewTriageResponse {
  return {
    reviewed_repo_id: 'repo-1',
    retained_hold_finding_ids: [],
    review_report_artifact_id: reviewReportId,
    execution_id: 'coordinator-1',
    disposition: 'human',
    rationale: 'The decision report rationale.',
    instructions: 'Keep the correction bounded to this finding.',
    review_work_unit_id: null,
    created_at: '2026-12-06T10:00:00Z',
    ...overrides,
  }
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

  it('keeps an optional note visible as included even when collapsed', async () => {
    answer.mutateAsync.mockResolvedValue({})
    render(<TaskHumanDecisionCard task={task} decision={decision()} canAuthority />)
    const toggle = screen.getByText('Note (optional)')
    expect((toggle.parentElement as HTMLDetailsElement).open).toBe(false)
    fireEvent.click(toggle)
    fireEvent.change(screen.getByRole('textbox'), { target: { value: 'my reason' } })
    fireEvent.click(screen.getByText(/Note included/))
    fireEvent.click(screen.getByRole('button', { name: 'Record answer' }))
    await waitFor(() => expect(answer.mutateAsync).toHaveBeenCalled())
    expect(answer.mutateAsync.mock.calls[0][0].body.note).toBe('my reason')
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

  function captureDecision() {
    return reviewFindingDecision({
      capture_finding_id: reviewFindingId,
      capture_instructions: 'Collect the missing synthetic development trace.',
      recommended_option_id: null,
      options: [
        { ...decision().options[1], id: 'correct', authority_effect: 'scope' },
        { ...decision().options[1], id: 'keep_open', authority_effect: 'scope' },
      ],
    })
  }

  const ready = {
    status: 'ready',
    scope: 'Existing synthetic data only',
    preparation_digest: 'd'.repeat(64),
  }
  const captureRadio = /Authorize one development capture/
  async function checkReady() {
    probe.mockResolvedValueOnce(ready)
    fireEvent.click(screen.getByRole('button', { name: /Check capture readiness|Check again/ }))
    return screen.findByRole('radio', { name: captureRadio })
  }

  it('requires an exact, successful check and explicit consent', async () => {
    answer.mutateAsync.mockResolvedValue({})
    render(<TaskHumanDecisionCard task={task} decision={captureDecision()} canAuthority />)
    expect(screen.queryByRole('radio', { name: captureRadio })).toBeNull()
    const radio = await checkReady()
    expect(probe).toHaveBeenCalledWith(task.id, 'decision-1')
    expect((radio as HTMLInputElement).checked).toBe(false)
    expect(screen.getByText('Existing synthetic data only')).toBeTruthy()
    expect(answer.mutateAsync).not.toHaveBeenCalled()
    fireEvent.click(radio)
    fireEvent.click(screen.getByRole('button', { name: /Authorize once/ }))
    await waitFor(() => expect(answer.mutateAsync).toHaveBeenCalledTimes(1))
    expect(answer.mutateAsync.mock.calls[0][0].body).toMatchObject({
      option_id: 'correct',
      capture_finding_id: reviewFindingId,
      development_capture_scope: ready.scope,
      capture_preparation_digest: ready.preparation_digest,
      note: null,
    })
  })

  it.each([
    ['access_missing', /prepare secure access to/],
    ['fixture_missing', /prepare synthetic test data/],
    ['both_missing', /prepare secure access and synthetic test data/],
    ['not_configured', /No development adapter/],
    ['unavailable', /could not verify/],
    ['ready', /could not verify/],
  ] as const)(
    'fails closed for missing or incomplete readiness %s and allows recovery',
    async (status, label) => {
      probe.mockResolvedValueOnce({ status })
      render(<TaskHumanDecisionCard task={task} decision={captureDecision()} canAuthority />)
      fireEvent.click(screen.getByRole('button', { name: 'Check capture readiness' }))
      expect(await screen.findByText(label)).toBeTruthy()
      expect(screen.queryByRole('radio', { name: captureRadio })).toBeNull()
      expect(answer.mutateAsync).not.toHaveBeenCalled()
      expect(await checkReady()).toBeTruthy()
    },
  )

  it('drops a stale permit and requires another check on conflict', async () => {
    answer.mutateAsync.mockRejectedValue(new ApiError('changed', 409))
    render(<TaskHumanDecisionCard task={task} decision={captureDecision()} canAuthority />)
    fireEvent.click(await checkReady())
    fireEvent.click(screen.getByRole('button', { name: /Authorize once/ }))
    await waitFor(() => expect(screen.queryByRole('radio', { name: captureRadio })).toBeNull())
    expect(
      (screen.getByRole('button', { name: 'Record answer' }) as HTMLButtonElement).disabled,
    ).toBe(true)
  })

  it('never sends a permit after switching to an ordinary correction', async () => {
    answer.mutateAsync.mockResolvedValue({})
    render(<TaskHumanDecisionCard task={task} decision={captureDecision()} canAuthority />)
    fireEvent.click(await checkReady())
    fireEvent.click(screen.getByRole('radio', { name: /Correct using available evidence/ }))
    fireEvent.click(screen.getByRole('button', { name: 'Record answer' }))
    await waitFor(() => expect(answer.mutateAsync).toHaveBeenCalledTimes(1))
    const { body } = answer.mutateAsync.mock.calls[0][0]
    expect(body.option_id).toBe('correct')
    expect(body).not.toHaveProperty('development_capture_scope')
    expect(body).not.toHaveProperty('capture_finding_id')
    expect(body).not.toHaveProperty('capture_preparation_digest')
  })

  it('hides the check from non-admins and keeps old permissions unverified', () => {
    const { rerender } = render(
      <TaskHumanDecisionCard task={task} decision={captureDecision()} canAuthority={false} />,
    )
    expect(screen.queryByRole('button', { name: 'Check capture readiness' })).toBeNull()
    rerender(
      <TaskHumanDecisionCard
        task={task}
        decision={{
          ...captureDecision(),
          state: 'answered',
          answered_option_id: 'correct',
          development_capture_scope: 'Single dev trace',
          capture_execution_id: 'attempt-42',
        }}
        canAuthority
      />,
    )
    expect(screen.queryByRole('radio')).toBeNull()
    expect(screen.getByText('Single dev trace')).toBeTruthy()
    expect(screen.getByText('attempt-42')).toBeTruthy()
    expect(screen.getByText(/no verified capture receipt/)).toBeTruthy()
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

  it('announces review finding details while they load', () => {
    answer.findingsLoading = true
    render(<TaskHumanDecisionCard task={task} decision={reviewFindingDecision()} canAuthority />)

    expect(screen.getByRole('status').textContent).toMatch(/Loading finding details/)
    expect(screen.getByText('Technical details')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Record answer' })).toBeTruthy()
  })

  it('keeps exact references and the answer controls when finding details fail to load', () => {
    answer.findingsError = true
    render(<TaskHumanDecisionCard task={task} decision={reviewFindingDecision()} canAuthority />)

    expect(screen.getByText(/Finding details could not be loaded/)).toBeTruthy()
    expect(screen.getByText('Technical details')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Record answer' })).toBeTruthy()
  })

  it('does not claim finding details are available when none match', () => {
    answer.findings = []
    render(<TaskHumanDecisionCard task={task} decision={reviewFindingDecision()} canAuthority />)

    expect(screen.getByText(/Finding details are not available/)).toBeTruthy()
    expect(screen.queryByText('Review findings need your decision')).not.toBeNull()
  })

  it('resolves a missing execution from the exact source only and skips unrelated lookups', () => {
    answer.coordination = { authorization_version: 1, review_triage: [reviewTriage()] }
    const source = continuationRequest({
      id: 'source-1',
      kind: 'review_findings',
      review_report_artifact_id: reviewReportId,
      execution_id: 'coordinator-1',
    })
    answer.coordinationRequest = source
    const question = reviewFindingDecision({
      source_kind: 'coordination_request',
      source_id: source.id,
    })
    const view = render(<TaskHumanDecisionCard task={task} decision={question} canAuthority />)
    expect(lookup).toHaveBeenCalledWith(source.id)
    expect(screen.getByText('The decision report rationale.')).toBeTruthy()
    answer.coordinationRequest = { ...source, id: 'other' }
    view.rerender(<TaskHumanDecisionCard task={task} decision={question} canAuthority />)
    expect(screen.queryByText('The decision report rationale.')).toBeNull()
    lookup.mockClear()
    view.rerender(
      <TaskHumanDecisionCard
        task={task}
        decision={decision({ source_kind: 'coordination_request' })}
        canAuthority
      />,
    )
    expect(lookup).not.toHaveBeenCalled()
  })

  it('shows readable evidence and exact triage for a carried-forward finding', () => {
    const originalReportId = '44444444-4444-4444-8444-444444444444'
    const unrelatedReportId = '55555555-5555-4555-8555-555555555555'
    const sourceRequest = continuationRequest({
      id: 'review-request-1',
      kind: 'review_findings',
      review_report_artifact_id: reviewReportId,
      review_report_digest: 'f'.repeat(64),
      review_producer_execution_id: 'producer-1',
      execution_id: 'coordinator-1',
      source_subject_kind: 'commit_range',
      source_subject_id: 'range-1',
    })
    answer.coordinationRequest = sourceRequest
    answer.coordination = {
      authorization_version: 1,
      review_triage: [
        reviewTriage({
          review_report_artifact_id: unrelatedReportId,
          execution_id: 'other-coordinator',
          rationale: 'Unrelated latest rationale.',
          instructions: 'Unrelated latest instructions.',
        }),
        reviewTriage(),
      ],
    }
    answer.findings = [
      reviewFinding({
        report_artifact_id: originalReportId,
        evidence: 'The final retry is dropped before the response is read.',
        invariant: 'Every accepted attempt must return a response.',
        locations: [
          {
            path: 'src/retry.ts',
            line_start: 41,
            line_end: 47,
            attribution_kind: 'work_unit',
            work_unit_id: 'unit-1',
            execution_id: 'execution-1',
            actor: { kind: 'agent', id: 'agent-1' },
          },
          {
            path: 'src/retry.ts',
            line_start: 70,
            line_end: null,
            attribution_kind: 'preexisting',
            work_unit_id: null,
            execution_id: null,
            actor: null,
          },
          {
            path: 'src/retry.test.ts',
            line_start: 12,
            line_end: 13,
            attribution_kind: 'upstream',
            work_unit_id: null,
            execution_id: null,
            actor: null,
          },
          {
            path: 'src/retry.test.ts',
            line_start: 30,
            line_end: 31,
            attribution_kind: 'unattributed',
            work_unit_id: null,
            execution_id: null,
            actor: null,
          },
        ],
      }),
    ]
    render(
      <TaskHumanDecisionCard
        task={task}
        decision={reviewFindingDecision({
          source_kind: 'coordination_request',
          source_id: sourceRequest.id,
          raised_by_execution_id: 'coordinator-1',
        })}
        canAuthority
      />,
    )

    expect(screen.getByText('The final retry is dropped before the response is read.')).toBeTruthy()
    expect(screen.getByText('Every accepted attempt must return a response.')).toBeTruthy()
    expect(screen.getAllByText('src/retry.ts').length).toBeGreaterThan(0)
    expect(screen.getByText('· lines 41-47')).toBeTruthy()
    expect(screen.getByText('The decision report rationale.')).toBeTruthy()
    expect(lookup).not.toHaveBeenCalled()
    expect(screen.getByText('Keep the correction bounded to this finding.')).toBeTruthy()
    expect(screen.queryByText('Unrelated latest rationale.')).toBeNull()
    expect(screen.queryByText('Unrelated latest instructions.')).toBeNull()
    expect(screen.getByText(/Carried forward from an earlier review/)).toBeTruthy()
    for (const reference of screen.getAllByText(originalReportId)) {
      expect(reference.closest('details')?.open).toBe(false)
    }
    expect(screen.getByText('Show 1 more location')).toBeTruthy()

    const findingCard = screen.getByTestId(`review-finding-${reviewFindingId}`)
    fireEvent.click(within(findingCard).getByText('Source report and provenance'))
    expect(within(findingCard).getAllByText(originalReportId).length).toBeGreaterThan(0)
    expect(within(findingCard).getAllByText(reviewReportId).length).toBeGreaterThan(0)
    expect(screen.getByRole('button', { name: 'Record answer' })).toBeTruthy()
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

  it('shows the previous answer as history only, without selecting or sending it', () => {
    answer.items = [
      reviewFindingDecision({
        id: 'old',
        state: 'answered',
        authorization_version: 1,
        answered_option_id: 'b',
        answered_at: '2026-12-08',
      }),
      reviewFindingDecision({
        id: 'new',
        authorization_version: 2,
        recommended_option_id: null,
        created_at: '2026-12-09',
      }),
      decision({ id: 'obsolete', state: 'superseded' }),
    ]
    render(<TaskHumanDecisionsPanel task={task} members={[]} />)
    expect(screen.getByText(/Previous answer for these findings · Widen scope/)).toBeTruthy()
    expect(screen.getByText(/team authorization has changed since that answer/)).toBeTruthy()
    expect(screen.getByText(/Answers recorded on this task · 1/)).toBeTruthy()
    expect(
      (screen.getByRole('button', { name: 'Record answer' }) as HTMLButtonElement).disabled,
    ).toBe(true)
    expect(answer.mutateAsync).not.toHaveBeenCalled()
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

  it('opens a long history without looking up every old continuation', () => {
    answer.items = Array.from({ length: 29 }, (_, i) =>
      decision({
        id: 'past-' + i,
        state: 'answered',
        answered_option_id: 'b',
        continuation_failed: false,
        question: 'Prior question ' + i,
        resume_request_id: 'request-' + i,
        answered_at: '2026-12-09T12:10:00Z',
      }),
    )
    render(<TaskHumanDecisionsPanel task={task} members={[]} />)
    fireEvent.click(screen.getByText('Decision history (29)'))
    expect(screen.getAllByText('Widen scope')).toHaveLength(29)
    expect(lookup).not.toHaveBeenCalled()
    fireEvent.click(screen.getByText('Prior question 3'))
    expect(lookup).toHaveBeenCalledWith('request-3')
    lookup.mockClear()
    fireEvent.click(screen.getByText('Prior question 8'))
    expect(lookup).toHaveBeenCalledWith('request-8')
    expect(lookup).not.toHaveBeenCalledWith('request-3')
    expect(screen.getAllByTestId('human-decision-card')).toHaveLength(1)
    fireEvent.click(screen.getByRole('button', { name: /Prior question 8 / }))
    expect(screen.queryByTestId('human-decision-card')).toBeNull()
  })

  it('never offers an old review decision while team authorization is loading', () => {
    answer.items = [
      reviewFindingDecision({
        source_kind: 'coordination_request',
        authorization_version: 1,
        range_question: true,
        question: '¿Cómo resolvemos esta revisión?',
      }),
    ]
    const view = render(<TaskHumanDecisionsPanel task={task} members={[]} />)
    expect(screen.getByText(/Checking which review decisions/)).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Record answer' })).toBeNull()
    answer.coordination = { authorization_version: 2 }
    view.rerender(<TaskHumanDecisionsPanel task={task} members={[]} />)
    expect(screen.getByText('Decision history (1)')).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Record answer' })).toBeNull()
  })

  it('retains previous authorization questions as read-only history without hiding new decisions', () => {
    answer.coordination = { authorization_version: 2 }
    answer.items = [
      reviewFindingDecision({
        id: 'old-question',
        source_kind: 'coordination_request',
        authorization_version: 1,
      }),
      decision({
        id: 'current-question',
        authorization_version: 2,
        question: 'Deploy this revision?',
      }),
    ]
    render(<TaskHumanDecisionsPanel task={task} members={[]} />)
    expect(screen.getByText('Deploy this revision?')).toBeTruthy()
    fireEvent.click(screen.getByText('Decision history (1)'))
    expect(screen.getByText('Previous authorization')).toBeTruthy()
    expect(screen.getAllByRole('button', { name: 'Record answer' })).toHaveLength(1)
    expect(screen.getByText(/cannot be applied now/)).toBeTruthy()
  })

  it('keeps distinct open questions separate even when they name the same finding', () => {
    answer.items = [
      reviewFindingDecision({ id: 'decision-1' }),
      reviewFindingDecision({ id: 'decision-2' }),
    ]
    render(<TaskHumanDecisionsPanel task={task} members={[]} />)

    expect(screen.getAllByTestId('human-decision-card')).toHaveLength(2)
    expect(screen.getAllByRole('button', { name: 'Record answer' })).toHaveLength(2)
  })

  it('labels a superseded review question as history without claiming an answer', () => {
    answer.items = [
      reviewFindingDecision({
        id: 'decision-superseded',
        state: 'superseded',
        answered_option_id: null,
      }),
    ]
    render(<TaskHumanDecisionsPanel task={task} members={[]} />)

    fireEvent.click(screen.getByText('Decision history (1)'))
    expect(screen.getByText('Superseded')).toBeTruthy()
    expect(screen.getByText('No answer was recorded.')).toBeTruthy()
    expect(screen.getByText('A newer request replaced this one.')).toBeTruthy()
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
