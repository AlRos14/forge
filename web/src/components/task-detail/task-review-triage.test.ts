import { describe, expect, it } from 'vitest'
import type {
  HumanDecisionResponse,
  ReviewFindingResponse,
  TaskCoordinationOverviewResponse,
  TaskCoordinationRequestResponse,
  TaskReviewTriageResponse,
  TaskReworkAutomationIntentResponse,
  WorkUnitResponse,
} from '@/types/generated'
import { deriveReviewFindingsProjection } from './task-review-triage'

function overview({
  triages = [],
  dispatchState = 'idle',
  lifecycleState = 'active',
  revokedAt = null,
  batchState = null,
}: {
  triages?: TaskReviewTriageResponse[]
  dispatchState?: 'idle' | 'paused' | 'cancelled'
  lifecycleState?: TaskCoordinationOverviewResponse['lifecycle']['state']
  revokedAt?: string | null
  batchState?: string | null
} = {}): TaskCoordinationOverviewResponse {
  return {
    task_id: 'task-1',
    task_version: 4,
    lifecycle: {
      task_id: 'task-1',
      state: lifecycleState,
      version: 2,
      reason_kind: null,
      reason_ref: null,
      created_at: '',
      updated_at: '',
    },
    dispatch: {
      task_id: 'task-1',
      state: dispatchState,
      version: 1,
      requested_by: null,
      reason: null,
      created_at: '',
      updated_at: '',
    },
    mode: 'prepare_and_execute',
    authorization_version: 3,
    revoked_at: revokedAt,
    revoke_reason: null,
    requested_by: 'user-1',
    coordinator: null,
    team: [],
    team_digest: 'team-digest',
    envelope: {},
    envelope_digest: 'envelope-digest',
    turn_count: 2,
    max_turns: 8,
    quality_request_count: 0,
    max_quality_requests: 8,
    can_authorize: true,
    can_request: true,
    project_plan_batch_scope: batchState
      ? { batch_id: 'batch-1', batch_state: batchState, task_state: 'started', blocker: null }
      : null,
    blockers: [],
    latest_request: null,
    latest_plan: null,
    review_triage: triages,
  }
}

function request(
  overrides: Partial<{
    state: 'requested' | 'running' | 'triaged' | 'uncertain' | 'failed' | 'cancelled'
    execution_id: string | null
    review_report_artifact_id: string | null
    review_report_digest: string | null
    review_producer_execution_id: string | null
  }> = {},
): TaskCoordinationRequestResponse {
  return {
    id: 'coordination-request-1',
    task_id: 'task-1',
    kind: 'review_findings',
    source_subject_kind: null,
    source_subject_id: null,
    source_subject_digest: null,
    resumes_request_id: null,
    mode: 'prepare_and_execute',
    state: overrides.state ?? 'requested',
    authorization_version: 3,
    objective_digest: 'objective-digest',
    request_digest: 'request-digest',
    brief: {
      objective: 'Review exact findings',
      constraints: null,
      acceptance_criteria: [],
      context: null,
    },
    wake_id: 'wake-1',
    execution_id: overrides.execution_id ?? null,
    plan_artifact_id: null,
    failure_code: null,
    failure_message: null,
    version: 1,
    created_at: '',
    updated_at: '',
    completed_at: null,
    review_report_artifact_id:
      overrides.review_report_artifact_id === undefined
        ? 'review-report-1'
        : overrides.review_report_artifact_id,
    review_report_digest:
      overrides.review_report_digest === undefined
        ? 'a'.repeat(64)
        : overrides.review_report_digest,
    review_producer_execution_id:
      overrides.review_producer_execution_id === undefined
        ? 'reviewer-execution-1'
        : overrides.review_producer_execution_id,
  } satisfies TaskCoordinationRequestResponse
}

function triage(
  disposition: TaskReviewTriageResponse['disposition'],
  overrides: Partial<TaskReviewTriageResponse> = {},
): TaskReviewTriageResponse {
  return {
    reviewed_repo_id: 'repo-1',
    retained_hold_finding_ids: [],
    review_report_artifact_id: 'review-report-1',
    execution_id: 'coordinator-execution-1',
    disposition,
    rationale: 'The report finding is reproducible.',
    instructions: 'Stay within the existing Task scope.',
    review_work_unit_id: disposition === 'recheck' ? 'review-work-unit-1' : null,
    created_at: '',
    ...overrides,
  }
}

function workUnit(id: string, overrides: Partial<WorkUnitResponse> = {}): WorkUnitResponse {
  return {
    id,
    task_id: 'task-1',
    repository_ids: [],
    integrations: [],
    parent_work_unit_id: null,
    title: 'Recheck exact result',
    scope: 'Same frozen result',
    execution_instructions: null,
    status: 'open',
    role: 'reviewer',
    assigned_actor: { kind: 'agent', id: 'reviewer-1' },
    requires_integration: false,
    provenance: null,
    review_approval_gate_id: null,
    review_approval_line_id: null,
    created_by: { kind: 'agent', id: 'coordinator-1' },
    version: 1,
    created_at: '',
    updated_at: '',
    readiness: {
      runnable: true,
      ready_for_allocation: true,
      active_execution_ids: [],
      unsatisfied_dependency_ids: [],
      awaiting_integration: false,
      awaiting_acceptance: false,
      awaiting_review_approval: false,
    },
    review_subject: null,
    ...overrides,
  }
}

function automationIntent(
  state: TaskReworkAutomationIntentResponse['state'],
  overrides: Partial<TaskReworkAutomationIntentResponse> = {},
): TaskReworkAutomationIntentResponse {
  return {
    id: 'automation-1',
    review_report_artifact_id: 'review-report-1',
    reviewed_work_unit_id: 'implementation-1',
    reviewed_work_unit_version: 2,
    state,
    block_reason: null,
    correction_work_unit_id: null,
    review_work_unit_id: null,
    reconciled_manual_receipt_id: null,
    rework_round: null,
    created_at: '',
    updated_at: '',
    ...overrides,
  }
}

function reviewFinding(
  id: string,
  overrides: Partial<ReviewFindingResponse> = {},
): ReviewFindingResponse {
  return {
    id,
    task_id: 'task-1',
    repo_id: 'repo-1',
    range_id: 'range-1',
    report_artifact_id: 'review-report-1',
    label: id,
    severity: 'P1',
    title: `Finding ${id}`,
    evidence: 'The candidate still violates the recorded invariant.',
    invariant: null,
    anchor_commit: 'a'.repeat(40),
    open: true,
    locations: [],
    disposition: 'human',
    correction_work_unit_ids: [],
    resolutions: [],
    created_at: '',
    ...overrides,
  }
}

function humanDecision(
  id: string,
  overrides: Partial<HumanDecisionResponse> = {},
): HumanDecisionResponse {
  return {
    id,
    task_id: 'task-1',
    source_kind: 'coordination_request',
    source_id: 'coordination-request-1',
    raised_by_execution_id: 'coordinator-execution-1',
    authorization_version: 3,
    question: 'Choose how to handle the Human-routed findings.',
    options: [
      {
        id: 'correct',
        label: 'Create corrections',
        description: 'Create correction WorkUnits.',
        consequence: 'Correction work starts from the current integrated HEAD.',
        authority_effect: 'scope',
      },
      {
        id: 'keep_open',
        label: 'Keep them open',
        description: 'Leave Human-routed findings open.',
        consequence: 'Open P0/P1 findings continue to block review coverage.',
        authority_effect: 'scope',
      },
    ],
    recommended_option_id: null,
    recommendation_rationale: null,
    evidence_links: [{ kind: 'review_report', id: 'review-report-1', digest: 'b'.repeat(64) }],
    max_authority_effect: 'scope',
    state: 'open',
    answered_by_user_id: null,
    answered_option_id: null,
    answer_note: null,
    answered_at: null,
    resumes_request_id: null,
    resume_request_id: null,
    version: 1,
    created_at: '',
    updated_at: '',
    ...overrides,
  }
}

function activeCorrection(id = 'correction-1'): WorkUnitResponse {
  return workUnit(id, {
    title: 'Correct range findings: Fresh P2',
    role: 'implementer',
    provenance: { kind: 'artifact', id: 'review-report-1' },
    readiness: {
      ...workUnit(id).readiness,
      active_execution_ids: ['execution-correction-1'],
    },
  })
}

describe('review findings continuation projection', () => {
  it('shows an in-flight exact report request and keeps reviewer and coordinator executions distinct', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview(),
      request: request({ state: 'running', execution_id: 'coordinator-execution-1' }),
    })

    expect(projection?.stateLabel).toBe('running')
    expect(projection?.reportId).toBe('review-report-1')
    expect(projection?.producerExecutionId).toBe('reviewer-execution-1')
    expect(projection?.action.owner).toBe('Coordinator Agent')
    expect(projection?.action.detail).toMatch(
      /No disposition, correction, or Gate result is inferred/,
    )
  })

  it('fails closed when the triaged request does not match the coordinator execution receipt', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('correct')] }),
      request: request({ state: 'triaged', execution_id: 'different-coordinator-execution' }),
    })

    expect(projection?.triage).toBeNull()
    expect(projection?.action.kind).toBe('blocked')
    expect(projection?.action.summary).toMatch(/receipt is missing/i)
  })

  it('fails closed when nullable ReviewReport source fields are absent', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview(),
      request: request({
        state: 'triaged',
        execution_id: 'coordinator-execution-1',
        review_report_digest: null,
      }),
    })

    expect(projection?.reportDigest).toBeNull()
    expect(projection?.action.kind).toBe('blocked')
    expect(projection?.action.summary).toMatch(/incomplete source references/i)
  })

  it('does not treat a correct disposition as a created correction without a continuation intent', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('correct')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
    })

    expect(projection?.triage?.disposition).toBe('correct')
    expect(projection?.action.kind).toBe('manual')
    expect(projection?.reworkIntent).toBeNull()
    expect(projection?.correctionWorkUnit).toBeNull()
  })

  it('recognizes linked range corrections without a result automation receipt', () => {
    const input = {
      overview: overview({ triages: [triage('correct')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      reviewFindings: [
        reviewFinding('carried', {
          disposition: 'correct',
          report_artifact_id: 'earlier-report',
          correction_work_unit_ids: ['correction-1'],
        }),
      ],
      workUnits: [activeCorrection()],
    }
    const running = deriveReviewFindingsProjection(input)
    expect(running?.action.owner).toBe('Forge')
    expect(running?.action.summary).toMatch(/team is correcting/i)
    expect(running?.reworkIntent).toBeNull()
    expect(running?.escalatedToHuman).toBe(false)
    const idle = { ...activeCorrection(), readiness: workUnit('correction-1').readiness }
    const project = (unit: WorkUnitResponse) =>
      deriveReviewFindingsProjection({ ...input, workUnits: [unit] })
    expect(project(idle)?.action.summary).toMatch(/awaits execution/i)
    expect(project({ ...idle, status: 'completed' })?.action.summary).toMatch(/work is complete/i)
    expect(project({ ...idle, status: 'cancelled' })?.action.kind).toBe('manual')
    expect(
      project({ ...idle, provenance: { kind: 'artifact', id: 'another-report' } })?.action.kind,
    ).toBe('manual')
    expect(
      deriveReviewFindingsProjection({ ...input, reviewFindingsState: 'loading' })?.action.owner,
    ).toBe('Forge')
    expect(deriveReviewFindingsProjection({ ...input, reviewFindings: [] })?.action.kind).toBe(
      'manual',
    )
  })

  it('shows queued correction only from the exact durable automation intent', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('correct')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      automationIntents: [automationIntent('pending')],
    })

    expect(projection?.action.kind).toBe('wait')
    expect(projection?.action.owner).toBe('Forge')
    expect(projection?.action.summary).toMatch(/durably queued/i)
    expect(projection?.reworkIntent?.state).toBe('pending')
    expect(projection?.reworkIntent?.review_report_artifact_id).toBe(
      projection?.request.review_report_artifact_id,
    )
    expect(projection?.correctionWorkUnit).toBeNull()
  })

  it('keeps a human disposition blocked and does not create correction or review work', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('human')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      automationIntents: [automationIntent('pending')],
    })

    expect(projection?.escalatedToHuman).toBe(true)
    expect(projection?.action.kind).toBe('blocked')
    expect(projection?.action.owner).toBe('You')
    expect(projection?.action.detail).toMatch(/No correction or fresh review WorkUnit is created/)
  })

  it('does not infer an applicable hold from a historical keep_open answer', () => {
    const old = humanDecision('old', {
      state: 'answered',
      answered_option_id: 'keep_open',
      evidence_links: [
        { kind: 'review_report', id: 'prior-review-report', digest: 'c'.repeat(64) },
      ],
    })
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('human', { retained_hold_finding_ids: [] })] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      workUnits: [],
      reviewFindings: [
        reviewFinding('same-finding', { report_artifact_id: 'prior-review-report' }),
      ],
      humanDecisions: [old],
    })
    expect(projection?.heldFindings).toEqual([])
    expect(projection?.action.detail).not.toMatch(/No further reply is needed/)
  })

  it.each(['wait_for_evidence', 'wait_for_design'] as const)(
    'projects %s without creating a decision or a missing correction',
    (disposition) => {
      const condition = 'Confirm the contract in the approved design'
      const projection = deriveReviewFindingsProjection({
        overview: overview({ triages: [triage(disposition, { instructions: condition })] }),
        request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
        reviewFindings: [reviewFinding('gap', { disposition, resume_when: condition })],
      })
      expect(projection?.action.kind).toBe('wait')
      expect(projection?.action.detail).toContain(condition)
      expect(projection?.escalatedToHuman).toBe(false)
      expect(projection?.actionableHumanFindings).toEqual([])
      expect(projection?.findingProgress[0]?.state).toBe('waiting')
    },
  )

  it('excludes findings from another repository even when a stale payload names a hold', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({
        triages: [triage('human', { retained_hold_finding_ids: ['foreign'] })],
      }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      workUnits: [],
      reviewFindings: [reviewFinding('foreign', { repo_id: 'repo-2' })],
      humanDecisions: [],
    })
    expect(projection?.heldFindings).toEqual([])
    expect(projection?.findingProgress).toEqual([])
  })

  it('keeps mixed authorized correction running while a held P1 remains open without a pending question', () => {
    const heldP1 = reviewFinding('25523e7e', {
      report_artifact_id: 'prior-review-report',
      title: 'Authorization boundary still accepts the forged claim',
    })
    const currentP2 = reviewFinding('p2-current', {
      severity: 'P2',
      disposition: 'correct',
      title: 'Recover the stale triage notice',
      correction_work_unit_ids: ['correction-1'],
    })
    const keepOpen = humanDecision('6c5063bd', {
      state: 'answered',
      answered_by_user_id: 'user-1',
      answered_option_id: 'keep_open',
      answered_at: '2026-12-04T10:00:00Z',
      evidence_links: [
        { kind: 'review_report', id: 'prior-review-report', digest: 'c'.repeat(64) },
      ],
    })

    const projection = deriveReviewFindingsProjection({
      overview: overview({
        triages: [triage('human', { retained_hold_finding_ids: ['25523e7e'] })],
      }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      workUnits: [activeCorrection()],
      workUnitsState: 'loaded',
      reviewFindings: [heldP1, currentP2],
      humanDecisions: [keepOpen],
    })

    expect(projection?.pendingHumanDecision).toBeNull()
    expect(projection?.escalatedToHuman).toBe(false)
    expect(projection?.action.kind).toBe('wait')
    expect(projection?.action.summary).toMatch(/Local correction work is running/)
    expect(projection?.action.detail).toContain('No further reply is needed here.')
    expect(projection?.action.detail).not.toContain('keep_open')
    expect(projection?.action.summary).toMatch(/held findings remain open/)
    expect(projection?.action.detail).not.toMatch(
      /No correction or fresh review WorkUnit is created/,
    )
    expect(projection?.action.detail).not.toMatch(/You must decide/)
    expect(projection?.correctionWorkUnits.map((unit) => unit.id)).toEqual(['correction-1'])
    expect(projection?.heldFindings.map((finding) => finding.id)).toEqual(['25523e7e'])
    expect(projection?.blockers.join(' ')).toMatch(/25523e7e/)
    expect(projection?.blockers.join(' ')).toMatch(/held open by a recorded Human decision/)
    expect(projection?.blockers.join(' ')).toMatch(/blocks review coverage and dependent work/)
  })

  it('shows local correction running alongside a pending Human question and keeps the P1 warning', () => {
    const openP1 = reviewFinding('a9431bf3', { title: 'Required P1 remains open' })
    const currentP2 = reviewFinding('p2-current', {
      severity: 'P2',
      disposition: 'correct',
      correction_work_unit_ids: ['correction-1'],
    })
    const pending = humanDecision('23310fb8', { state: 'open' })

    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('human')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      workUnits: [activeCorrection()],
      reviewFindings: [openP1, currentP2],
      humanDecisions: [pending],
    })

    expect(projection?.pendingHumanDecision?.id).toBe('23310fb8')
    expect(projection?.escalatedToHuman).toBe(true)
    expect(projection?.action.kind).toBe('wait')
    expect(projection?.action.summary).toMatch(/Local correction work is running/)
    expect(projection?.action.summary).toMatch(/Human decision is also open/)
    expect(projection?.action.detail).toMatch(/does not create, pass, or replace/)
    expect(projection?.blockers.join(' ')).toMatch(/Human decision 23310fb8 is open/)
    expect(projection?.blockers.join(' ')).toMatch(/a9431bf3/)
  })

  it('treats a new Human-routed finding without a recorded answer as actionable rather than held', () => {
    const newP1 = reviewFinding('new-p1', { title: 'New Authorization P1' })

    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('human')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      reviewFindings: [newP1],
      humanDecisions: [],
      humanDecisionsState: 'loaded',
    })

    expect(projection?.pendingHumanDecision).toBeNull()
    expect(projection?.heldFindings).toEqual([])
    expect(projection?.actionableHumanFindings.map((finding) => finding.id)).toEqual(['new-p1'])
    expect(projection?.escalatedToHuman).toBe(true)
    expect(projection?.action.kind).toBe('blocked')
    expect(projection?.action.summary).toMatch(/Human-routed review findings need a decision/)
    expect(projection?.action.detail).toMatch(/no applicable Human decision/)
    expect(projection?.action.detail).not.toMatch(/held by a recorded Human decision/)
    expect(projection?.blockers.join(' ')).toMatch(/new-p1 has no applicable Human decision/)
  })

  it('fails closed while Human decision records are loading', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('human')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      reviewFindings: [reviewFinding('p1-current')],
      humanDecisionsState: 'loading',
    })

    expect(projection?.action.kind).toBe('wait')
    expect(projection?.action.summary).toMatch(/Loading the exact Human decision records/)
    expect(projection?.escalatedToHuman).toBe(false)
    expect(projection?.heldFindings).toEqual([])
    expect(projection?.pendingHumanDecision).toBeNull()
  })

  it('fails closed when Human decision records cannot be loaded', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('human')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      reviewFindings: [reviewFinding('p1-current')],
      humanDecisionsState: 'error',
    })

    expect(projection?.action.kind).toBe('blocked')
    expect(projection?.action.summary).toMatch(/Human decision records could not be loaded/)
    expect(projection?.escalatedToHuman).toBe(false)
    expect(projection?.heldFindings).toEqual([])
  })

  it('surfaces the pause before claiming mixed correction or Human progress', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('human')], dispatchState: 'paused' }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      reviewFindings: [reviewFinding('p1-current')],
      humanDecisions: [],
    })

    expect(projection?.action.kind).toBe('resume')
    expect(projection?.action.summary).toMatch(/paused after review findings/i)
    expect(projection?.blockers).toContain('The Task dispatch is paused.')
    expect(projection?.blockers.join(' ')).toMatch(/p1-current/)
    expect(projection?.escalatedToHuman).toBe(false)
  })

  it('does not turn an old Human aggregate disposition into a pending question when only local correction remains', () => {
    const currentP2 = reviewFinding('p2-current', {
      severity: 'P2',
      disposition: 'correct',
      correction_work_unit_ids: ['correction-1'],
    })
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('human')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      workUnits: [activeCorrection()],
      reviewFindings: [currentP2],
      humanDecisions: [],
      humanDecisionsState: 'loaded',
    })

    expect(projection?.pendingHumanDecision).toBeNull()
    expect(projection?.action.kind).toBe('wait')
    expect(projection?.action.summary).toMatch(
      /Local correction work is running for the exact ReviewReport/,
    )
    expect(projection?.action.detail).toMatch(/historical for the current review ledger/)
    expect(projection?.action.detail).not.toMatch(/Human question is pending/)
    expect(projection?.escalatedToHuman).toBe(false)
  })

  it('shows the exact recheck WorkUnit as awaiting dispatch without calling it a PASS', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('recheck')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      workUnits: [workUnit('review-work-unit-1')],
    })

    expect(projection?.reviewWorkUnit?.id).toBe('review-work-unit-1')
    expect(projection?.action.summary).toMatch(/awaits dispatch/i)
    expect(projection?.action.detail).toMatch(/new ReviewReport is required/i)
    expect(projection?.action.kind).toBe('wait')
    expect(projection?.triage?.disposition).toBe('recheck')
    expect(projection?.action.summary).not.toMatch(/\b(pass|approved|accepted)\b/i)
  })

  it('does not offer a duplicate request after an uncertain provider start', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview(),
      request: request({ state: 'uncertain' }),
    })

    expect(projection?.action.kind).toBe('blocked')
    expect(projection?.action.detail).toMatch(/Do not start a duplicate/i)
  })

  it('blocks an exact recheck follow-up while Task dispatch is paused', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('recheck')], dispatchState: 'paused' }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      workUnits: [workUnit('review-work-unit-1')],
    })

    expect(projection?.action.kind).toBe('resume')
    expect(projection?.action.summary).toMatch(/paused after review findings/i)
    expect(projection?.blockers).toContain('The Task dispatch is paused.')
  })

  it('blocks a correction follow-up while its Project batch is paused', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('correct')], batchState: 'paused' }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      automationIntents: [automationIntent('pending')],
    })

    expect(projection?.action.kind).toBe('blocked')
    expect(projection?.action.summary).toMatch(/Project batch is paused/i)
    expect(projection?.blockers).toContain('The Project batch is paused.')
  })

  it('blocks a triaged follow-up after coordination authorization is revoked', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('correct')], revokedAt: 'revoked-at' }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      automationIntents: [automationIntent('pending')],
    })

    expect(projection?.action.kind).toBe('authorize')
    expect(projection?.action.summary).toMatch(/authorization is revoked/i)
    expect(projection?.blockers).toContain('Coordination authorization is revoked.')
  })

  it('keeps TaskLifecycle done ahead of a stale triage or dispatch state', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({
        triages: [triage('human')],
        lifecycleState: 'done',
        dispatchState: 'cancelled',
        revokedAt: 'revoked-at',
      }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
    })

    expect(projection?.action.kind).toBe('done')
    expect(projection?.escalatedToHuman).toBe(false)
    expect(projection?.blockers).toEqual([])
  })

  it('keeps ready-to-merge lifecycle authority ahead of paused batch triage follow-up', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({
        triages: [triage('human')],
        lifecycleState: 'ready_to_merge',
        batchState: 'paused',
      }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
    })

    expect(projection?.action.summary).toMatch(/ready for integration/i)
    expect(projection?.action.detail).toMatch(/does not alter that authority/i)
    expect(projection?.escalatedToHuman).toBe(false)
    expect(projection?.blockers).toEqual([])
  })

  it('waits for continuation receipt loading instead of reporting no receipt', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('correct')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      automationIntentsState: 'loading',
    })

    expect(projection?.action.kind).toBe('wait')
    expect(projection?.action.summary).toMatch(/loading the correction continuation receipt/i)
    expect(projection?.blockers).toEqual([])
  })

  it('surfaces a retryable evidence error instead of inferring a missing WorkUnit', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('recheck')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      workUnitsState: 'error',
    })

    expect(projection?.action.kind).toBe('blocked')
    expect(projection?.action.summary).toMatch(/could not load the exact review WorkUnit/i)
    expect(projection?.action.detail).toMatch(/retry loading/i)
  })

  it('lets completed correction and review WorkUnits flow to current Gate evidence', () => {
    const projection = deriveReviewFindingsProjection({
      overview: overview({ triages: [triage('correct')] }),
      request: request({ state: 'triaged', execution_id: 'coordinator-execution-1' }),
      automationIntents: [
        automationIntent('completed', {
          correction_work_unit_id: 'correction-work-unit-1',
          review_work_unit_id: 'fresh-review-work-unit-1',
        }),
      ],
      workUnits: [
        workUnit('correction-work-unit-1', { status: 'completed' }),
        workUnit('fresh-review-work-unit-1', { status: 'completed' }),
      ],
    })

    expect(projection?.action.kind).toBe('wait')
    expect(projection?.action.summary).toMatch(/WorkUnits are complete/i)
    expect(projection?.action.detail).toMatch(/triage does not pass a Gate/i)
  })
})
