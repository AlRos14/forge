import { fireEvent, render, screen, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ReviewFindingResponse,
  TaskCoordinationRequestResponse,
  TaskReviewTriageResponse,
} from '@/types/generated'
import { TaskReviewFindingsPanel } from './task-review-findings-panel'

const panelState = vi.hoisted(() => ({
  findings: [] as ReviewFindingResponse[],
  findingsLoading: false,
  findingsError: false,
  refetch: vi.fn(),
  coordination: null as {
    latest_request?: TaskCoordinationRequestResponse | null
    review_triage?: TaskReviewTriageResponse[]
  } | null,
}))

vi.mock('@/api/hooks', () => ({
  useTaskReviewFindingsQuery: () => ({
    data: { items: panelState.findings, next_cursor: null },
    isLoading: panelState.findingsLoading,
    isError: panelState.findingsError,
    refetch: panelState.refetch,
  }),
  useTaskCoordinationQuery: () => ({
    data: panelState.coordination,
    isError: false,
    isFetching: false,
    refetch: vi.fn(),
  }),
}))

beforeEach(() => {
  panelState.findings = []
  panelState.findingsLoading = false
  panelState.findingsError = false
  panelState.coordination = null
  panelState.refetch.mockReset()
})

const currentReportId = '11111111-1111-4111-8111-111111111111'
const originalReportId = '22222222-2222-4222-8222-222222222222'
const unrelatedReportId = '33333333-3333-4333-8333-333333333333'
const currentFindingId = '44444444-4444-4444-8444-444444444444'
const originalFindingId = '55555555-5555-4555-8555-555555555555'

function finding(overrides: Partial<ReviewFindingResponse> = {}): ReviewFindingResponse {
  return {
    id: currentFindingId,
    task_id: 'task-1',
    repo_id: 'repo-1',
    range_id: 'range-1',
    report_artifact_id: currentReportId,
    label: 'F1',
    severity: 'P1',
    title: 'Retry loop drops the final attempt',
    evidence: 'Attempt 3 is discarded before the response is read.',
    invariant: 'Every accepted attempt must return a response.',
    anchor_commit: 'a'.repeat(40),
    open: true,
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
    ],
    disposition: 'human',
    correction_work_unit_ids: [],
    resolutions: [],
    created_at: '2026-12-06T10:00:00Z',
    ...overrides,
  }
}

function request(
  overrides: Partial<TaskCoordinationRequestResponse> = {},
): TaskCoordinationRequestResponse {
  return {
    id: 'review-request-1',
    task_id: 'task-1',
    kind: 'review_findings',
    review_report_artifact_id: currentReportId,
    review_report_digest: 'f'.repeat(64),
    review_producer_execution_id: 'producer-1',
    source_subject_kind: 'commit_range',
    source_subject_id: 'range-1',
    source_subject_digest: null,
    resumes_request_id: null,
    mode: 'prepare_and_execute',
    state: 'triaged',
    authorization_version: 1,
    objective_digest: 'c'.repeat(64),
    request_digest: 'e'.repeat(64),
    brief: {
      objective: 'Triage findings',
      constraints: null,
      acceptance_criteria: [],
      context: null,
    },
    wake_id: null,
    execution_id: 'coordinator-1',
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

function triage(overrides: Partial<TaskReviewTriageResponse> = {}): TaskReviewTriageResponse {
  return {
    reviewed_repo_id: 'repo-1',
    retained_hold_finding_ids: [],
    review_report_artifact_id: currentReportId,
    execution_id: 'coordinator-1',
    disposition: 'human',
    rationale: 'Current request rationale.',
    instructions: 'Keep the correction bounded to the exact finding.',
    review_work_unit_id: null,
    created_at: '2026-12-06T10:00:00Z',
    ...overrides,
  }
}

describe('TaskReviewFindingsPanel', () => {
  it('announces loading without claiming that no finding exists', () => {
    panelState.findingsLoading = true
    render(<TaskReviewFindingsPanel taskId="task-1" />)

    expect(screen.getByRole('status').textContent).toMatch(/Loading review findings/)
    expect(screen.queryByText(/No structured review finding/)).toBeNull()
  })

  it('offers a retry when findings cannot be loaded', () => {
    panelState.findingsError = true
    render(<TaskReviewFindingsPanel taskId="task-1" />)

    expect(screen.getByRole('alert').textContent).toMatch(/could not be loaded/)
    fireEvent.click(screen.getByRole('button', { name: 'Retry findings' }))
    expect(panelState.refetch).toHaveBeenCalled()
  })

  it('shows an empty state only after a successful load', () => {
    render(<TaskReviewFindingsPanel taskId="task-1" />)
    expect(screen.getByText(/No structured review finding is recorded/)).toBeTruthy()
  })

  it('states when evidence, requirement, or location detail is absent', () => {
    panelState.findings = [finding({ evidence: '', invariant: null, locations: [] })]
    render(<TaskReviewFindingsPanel taskId="task-1" />)

    expect(screen.getByText('No evidence text is recorded.')).toBeTruthy()
    expect(screen.getByText('No explicit violated requirement is recorded.')).toBeTruthy()
    expect(screen.getByText('No file location is recorded.')).toBeTruthy()
  })

  it('shows readable finding details and scopes triage to the exact current report', () => {
    panelState.coordination = {
      latest_request: request(),
      review_triage: [
        triage({
          review_report_artifact_id: unrelatedReportId,
          execution_id: 'other-coordinator',
          rationale: 'Unrelated latest rationale.',
          instructions: 'Unrelated latest instructions.',
        }),
        triage(),
      ],
    }
    panelState.findings = [
      finding(),
      finding({
        id: originalFindingId,
        report_artifact_id: originalReportId,
        label: 'F0',
        title: 'Provider capture is still missing',
        evidence: 'The provider output is not captured in the final result.',
        invariant: 'The result must preserve provider output.',
        locations: [],
      }),
    ]

    render(<TaskReviewFindingsPanel taskId="task-1" />)

    expect(screen.getByText(/2 open/)).toBeTruthy()
    expect(screen.getAllByText('Attempt 3 is discarded before the response is read.').length).toBe(
      1,
    )
    expect(screen.getByText('Every accepted attempt must return a response.')).toBeTruthy()
    expect(screen.getAllByText('src/retry.ts').length).toBeGreaterThan(0)
    expect(screen.getByText('· lines 41-47')).toBeTruthy()
    expect(screen.getByText('Current request rationale.')).toBeTruthy()
    expect(screen.getByText('Keep the correction bounded to the exact finding.')).toBeTruthy()
    expect(screen.queryByText('Unrelated latest rationale.')).toBeNull()
    expect(screen.queryByText('Unrelated latest instructions.')).toBeNull()
    expect(screen.getAllByTestId('review-triage-details').length).toBe(1)
    expect(screen.queryByRole('button', { name: 'Record answer' })).toBeNull()

    const originalFinding = screen.getByTestId(`review-finding-${originalFindingId}`)
    fireEvent.click(within(originalFinding).getByText('Source report and provenance'))
    expect(within(originalFinding).getAllByText(originalReportId).length).toBeGreaterThan(0)
    expect(within(originalFinding).queryByText(currentReportId)).toBeNull()
  })
})
