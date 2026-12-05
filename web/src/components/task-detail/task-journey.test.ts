import { describe, expect, it } from 'vitest'
import type {
  HumanDecisionResponse,
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  ReviewFindingResponse,
  ReviewLineResponse,
  Task,
  TaskCoordinationOverviewResponse,
  TaskCoordinationRequestResponse,
  TaskQualityRequestResponse,
  WorkUnitResponse,
} from '@/types/generated'
import { deriveJourney } from './task-journey'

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
    coordinator: null,
    team: [],
    team_digest: 'a'.repeat(64),
    envelope: {},
    envelope_digest: 'b'.repeat(64),
    turn_count: 1,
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
  }
}

function task(state: Task['lifecycle']['state'] = 'active'): Task {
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
      state,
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
    evidence: 'Recorded evidence.',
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
    source_id: 'request-1',
    raised_by_execution_id: 'coordinator-execution-1',
    authorization_version: 2,
    question: 'Keep the Human-routed finding open?',
    options: [],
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

function requestBase(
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

function quality(overrides: Partial<TaskQualityRequestResponse> = {}): TaskQualityRequestResponse {
  return {
    id: 'quality-1',
    task_id: 'task-1',
    source_kind: 'human',
    source_id: 'user-1',
    category: 'delivery_correction',
    target_kind: 'implementation',
    target_task_role_id: 'role-implementer',
    target_actor: null,
    summary: 'Fix it',
    findings: [],
    resolution_condition: 'Exact review passes',
    state: 'requires_human',
    handoff_id: null,
    work_unit_id: null,
    coordination_request_id: null,
    budget_round: 1,
    version: 1,
    created_at: '',
    updated_at: '',
    resolved_at: null,
    resolution_kind: null,
    resolution_ref: null,
    resolution_digest: null,
    quality_route: {
      id: 'review_line:line-1',
      round: 1,
      limit: 4,
      source_task_role_id: 'role-reviewer',
      escalation: null,
    },
    ...overrides,
  }
}

function reviewLine(overrides: Partial<ReviewLineResponse> = {}): ReviewLineResponse {
  return {
    id: 'line-1',
    task_id: 'task-1',
    root_work_unit_id: 'unit-1',
    current_work_unit_id: 'unit-1',
    current_work_unit_version: 2,
    current_result_execution_id: 'execution-1',
    current_result_artifact_id: 'artifact-result-1',
    current_commit_sha: null,
    current_workspace_id: null,
    current_snapshot_digest: null,
    current_manifest_id: null,
    latest_report_artifact_id: 'artifact-report-1',
    latest_verdict: null,
    revision: 1,
    created_at: '',
    updated_at: '',
    history: [],
    ...overrides,
  }
}

function rangeCheckpoint(
  overrides: Partial<ReviewCheckpointResponse> = {},
): ReviewCheckpointResponse {
  return {
    id: 'checkpoint-1',
    task_id: 'task-1',
    repo_id: 'repo-1',
    state: 'reviewed',
    reasons: ['final'],
    attempt: 1,
    base_commit: 'a'.repeat(40),
    head_commit: 'b'.repeat(40),
    range_id: 'range-1',
    review_work_unit_ids: ['review-unit-1'],
    blocked_code: null,
    blocked_commits: [],
    version: 2,
    created_at: '',
    updated_at: '',
    ...overrides,
  }
}

function reviewCoverage(
  overrides: Partial<RepoReviewCoverageResponse> = {},
): RepoReviewCoverageResponse {
  return {
    repo_id: 'repo-1',
    status: 'satisfied',
    reason_code: null,
    revision: 1,
    base_commit: 'a'.repeat(40),
    candidate_commit: 'b'.repeat(40),
    frontier_commit: 'b'.repeat(40),
    unreviewed_commits: 0,
    ranges: [],
    open_findings: { p0: 0, p1: 0, p2: 0, p3: 0 },
    open_finding_ids: [],
    active_checkpoint_id: null,
    snapshot_digest: 'c'.repeat(64),
    ...overrides,
  }
}

function pendingPlan(
  state: 'proposed' | 'approved' = 'proposed',
): NonNullable<TaskCoordinationOverviewResponse['latest_plan']> {
  return {
    artifact_id: 'artifact-1',
    task_id: 'task-1',
    request_id: 'request-1',
    mode: 'proposal',
    state,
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
  }
}

function materializedRangePlan(): NonNullable<TaskCoordinationOverviewResponse['latest_plan']> {
  return {
    ...pendingPlan('approved'),
    state: 'materialized',
    materialization: {
      id: 'mat-range',
      plan_artifact_id: 'artifact-1',
      plan_digest: 'e'.repeat(64),
      work_unit_ids: ['unit-1'],
      receipt_digest: 'f'.repeat(64),
      created_by: 'user-1',
      created_at: '',
    },
    review_checkpoints: [
      {
        key: 'final-range',
        after_work_unit_keys: ['implement'],
        repository_ids: [],
        reason: 'final',
      },
    ],
  }
}

const empty = {
  dispatch: undefined,
  workUnits: [],
  reviewLines: [],
  gates: [],
  qualityRequests: [],
  interventions: [],
}

describe('guided journey projection', () => {
  it('keeps a batch-owned plan on the Project batch controls', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
        latest_plan: pendingPlan(),
        project_plan_batch_scope: {
          batch_id: 'batch-1',
          batch_state: 'running',
          task_state: 'blocked',
          blocker: null,
        },
      }),
    })
    const plan = journey.stages.find((stage) => stage.id === 'plan')
    expect(plan?.summary).toMatch(/Project batch/)
    expect(plan?.detail).toMatch(/Project batch controls/)
    expect(journey.nextSummary).toMatch(/Project batch/)
  })

  it('keeps a proposed plan current and asks the human to review it', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
        latest_plan: pendingPlan(),
      }),
    })
    const plan = journey.stages.find((stage) => stage.id === 'plan')
    expect(plan?.status).toBe('current')
    expect(journey.nextSummary).toMatch(/review/i)
  })

  it.each(['proposed', 'approved'] as const)(
    'does not mark cancelled history complete while the current plan is %s',
    (state) => {
      const journey = deriveJourney({
        ...empty,
        task: task('ready'),
        coordination: overview({ latest_plan: pendingPlan(state) }),
        workUnits: Array.from({ length: 7 }, (_, index) =>
          workUnit({ id: `cancelled-${index}`, status: 'cancelled' }),
        ),
        reviewLines: [reviewLine({ current_work_unit_id: 'cancelled-0' })],
      })
      const execution = journey.stages.find((stage) => stage.id === 'execution')
      expect(execution?.status).toBe('not_started')
      expect(execution?.summary).toBe('No current WorkUnit exists')
      expect(journey.stages.find((stage) => stage.id === 'quality')?.status).toBe('not_started')
      expect(journey.stages.find((stage) => stage.id === 'plan')?.status).toBe('current')
    },
  )

  it('keeps the review of a current correction visible when its original unit was cancelled', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview(),
      workUnits: [
        workUnit({ id: 'original', status: 'cancelled' }),
        workUnit({ id: 'correction', status: 'completed' }),
      ],
      reviewLines: [
        reviewLine({
          root_work_unit_id: 'original',
          current_work_unit_id: 'correction',
          latest_verdict: 'request_changes',
          revision: 2,
        }),
      ],
    })
    expect(journey.stages.find((stage) => stage.id === 'quality')?.status).toBe('current')
    expect(journey.stages.find((stage) => stage.id === 'execution')?.status).toBe('done')
    expect(journey.stages.find((stage) => stage.id === 'execution')?.summary).toBe(
      '1 WorkUnit complete',
    )
  })

  it('puts an escalated quality cycle ahead of automatic coordination', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview(),
      workUnits: [workUnit()],
      qualityRequests: [quality()],
    })
    expect(journey.escalatedToHuman).toBe(true)
    expect(journey.nextOwner).toBe('You')
    expect(journey.stages.find((stage) => stage.id === 'quality')?.status).toBe('blocked')
    expect(journey.blockers.join(' ')).toMatch(/human/i)
  })

  it('surfaces a per-route cycle escalation reason from the durable route contract', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview(),
      workUnits: [workUnit()],
      qualityRequests: [
        quality({
          quality_route: {
            id: 'review_line:line-1',
            round: 3,
            limit: 4,
            source_task_role_id: 'role-reviewer',
            escalation: {
              reason_code: 'coordination.quality_route_ping_pong',
              reason:
                'pending quality targets alternate between TaskRoles reviewer and implementer',
              cycle_request_ids: ['q1', 'q2', 'q3'],
              cycle_task_role_ids: ['role-a', 'role-b', 'role-a'],
            },
          },
        }),
      ],
    })
    const stage = journey.stages.find((candidate) => candidate.id === 'quality')
    expect(stage?.status).toBe('blocked')
    expect(stage?.summary).toMatch(/Quality route escalated/)
    expect(stage?.detail).toMatch(/alternate between TaskRoles/)
    expect(journey.blockers.join(' ')).toMatch(/Quality route escalated/)
  })

  it('blocks execution when dispatch is paused but keeps existing work visible', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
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
      workUnits: [workUnit()],
    })
    const execution = journey.stages.find((stage) => stage.id === 'execution')
    expect(execution?.status).toBe('blocked')
    expect(execution?.summary).toMatch(/paused/i)
  })

  it('does not claim active actors just because the dispatch intent is running', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
        dispatch: {
          task_id: 'task-1',
          state: 'running',
          version: 2,
          requested_by: null,
          reason: null,
          created_at: '',
          updated_at: '',
        },
      }),
      workUnits: [workUnit()],
    })
    const execution = journey.stages.find((stage) => stage.id === 'execution')
    expect(journey.activeActors).toEqual([])
    expect(execution?.summary).toMatch(/0 active Execution/)
    expect(execution?.detail).toMatch(/not evidence that an Agent is active/i)
  })

  it('shows only WorkUnits with an exact active Execution as executing actors', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview(),
      workUnits: [
        workUnit({
          readiness: { ...workUnit().readiness, active_execution_ids: ['execution-1'] },
        }),
      ],
    })
    const execution = journey.stages.find((stage) => stage.id === 'execution')
    expect(journey.activeActors).toEqual([{ kind: 'agent', id: 'agent-1' }])
    expect(execution?.summary).toMatch(/1 active Execution/)
    expect(execution?.detail).toMatch(/currently record an active Execution/i)
  })

  it('keeps completed WorkUnits visible as waiting for integration', () => {
    const message = 'WorkUnit unit-1 is complete and requires integration.'
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
        blockers: [
          {
            code: 'integration.pending',
            message,
            task_role_id: null,
            actor_ref: null,
          },
        ],
      }),
      workUnits: [
        workUnit({
          status: 'completed',
          requires_integration: true,
          readiness: { ...workUnit().readiness, awaiting_integration: true },
        }),
      ],
    })
    const execution = journey.stages.find((stage) => stage.id === 'execution')
    const delivery = journey.stages.find((stage) => stage.id === 'delivery')
    expect(execution?.status).toBe('waiting')
    expect(execution?.summary).toMatch(/awaiting integration/)
    expect(delivery?.status).toBe('waiting')
    expect(delivery?.summary).toMatch(/Waiting for WorkUnit integration/)
    expect(journey.nextSummary).toMatch(/waiting for integration/i)
    expect(journey.blockers).toContain(message)
  })

  it('blocks delivery on an exact integration conflict while preserving completed history', () => {
    const message = 'WorkUnit unit-1 completed but its latest integration attempt conflicted.'
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
        blockers: [
          {
            code: 'integration.conflict',
            message,
            task_role_id: null,
            actor_ref: null,
          },
        ],
      }),
      workUnits: [
        workUnit({
          status: 'completed',
          requires_integration: true,
          readiness: { ...workUnit().readiness, awaiting_integration: true },
        }),
      ],
    })
    expect(journey.stages.find((stage) => stage.id === 'delivery')?.status).toBe('blocked')
    expect(journey.stages.find((stage) => stage.id === 'delivery')?.detail).toBe(message)
    expect(journey.nextSummary).toMatch(/integration needs attention/i)
  })

  it('describes automatic checkpoint review for a materialized range-review plan', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
        team: [
          {
            id: 'role-range-reviewer',
            role: 'reviewer',
            display_label: 'Range reviewer',
            coordination_mode: 'independent',
            capabilities: ['formal_review'],
            configuration: {
              schema_version: 1,
              display_label: 'Range reviewer',
              capabilities: ['formal_review'],
              rework: null,
            },
            version: 1,
            members: [
              {
                id: 'member-range-reviewer',
                actor_ref: { kind: 'agent', id: 'reviewer-agent' },
                display_name: 'Reviewer',
                harness: 'codex',
                status: 'active',
                version: 1,
              },
            ],
          },
        ],
        latest_plan: materializedRangePlan(),
      }),
      workUnits: [
        workUnit({
          status: 'completed',
          requires_integration: true,
          readiness: { ...workUnit().readiness, awaiting_integration: true },
        }),
      ],
      reviewCheckpoints: [],
      reviewCheckpointsState: 'loaded',
      reviewCoverage: [],
      reviewCoverageState: 'loaded',
    })
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    expect(quality?.status).toBe('waiting')
    expect(quality?.summary).toMatch(/Automatic range review/)
    expect(quality?.detail).toMatch(/exact integrated commit range/)
    expect(quality?.detail).toMatch(/automatic independent checkpoint review/)
    expect(quality?.detail).toMatch(/Range reviewer/)
    expect(quality?.detail).toMatch(/1 active member/)
    expect(quality?.detail).toMatch(/final-range/)
    expect(quality?.detail).toMatch(/0 recorded, 0 reviewed, 1 planned/)
    expect(quality?.detail).not.toMatch(/Create an exact reviewer subject/)
  })

  it('does not infer a range pass while checkpoint or coverage state is unavailable', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({ latest_plan: materializedRangePlan() }),
      workUnits: [workUnit({ status: 'completed' })],
      reviewCoverage: [reviewCoverage()],
      reviewCoverageState: 'loaded',
    })
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    expect(quality?.status).toBe('waiting')
    expect(quality?.summary).toMatch(/Automatic range review/)
    expect(quality?.detail).toMatch(/loading or unavailable/)
    expect(quality?.summary).not.toMatch(/passed/i)
  })

  it('marks quality complete only from durable range coverage, not WorkUnit completion', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({ latest_plan: materializedRangePlan() }),
      workUnits: [workUnit({ status: 'completed' })],
      reviewCheckpoints: [rangeCheckpoint()],
      reviewCheckpointsState: 'loaded',
      reviewCoverage: [reviewCoverage()],
      reviewCoverageState: 'loaded',
    })
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    expect(quality?.status).toBe('done')
    expect(quality?.summary).toBe('Range review passed')
    expect(quality?.detail).toMatch(/Durable range coverage is complete/)
    expect(quality?.detail).toMatch(/1 recorded, 1 reviewed/)
    expect(quality?.detail).not.toMatch(/Automatic range review is pending/)
  })

  it('never shows a pass for a blocked range checkpoint or open findings', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({ latest_plan: materializedRangePlan() }),
      workUnits: [workUnit({ status: 'completed' })],
      reviewCheckpoints: [
        rangeCheckpoint({ state: 'blocked', blocked_code: 'review.report.questions' }),
      ],
      reviewCheckpointsState: 'loaded',
      reviewCoverage: [
        reviewCoverage({ status: 'findings_open', open_findings: { p0: 1, p1: 0, p2: 0, p3: 0 } }),
      ],
      reviewCoverageState: 'loaded',
    })
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    expect(quality?.status).toBe('blocked')
    expect(quality?.summary).toMatch(/Range review needs attention/)
    expect(quality?.detail).toMatch(/review.report.questions/)
    expect(quality?.detail).toMatch(/findings open/)
    expect(quality?.summary).not.toMatch(/passed/i)
  })

  it('keeps a Done Task waiting when durable range coverage has not passed', () => {
    const journey = deriveJourney({
      ...empty,
      task: task('done'),
      coordination: overview({
        lifecycle: { ...overview().lifecycle, state: 'done' },
        latest_plan: materializedRangePlan(),
      }),
      workUnits: [workUnit({ status: 'completed' })],
      reviewCheckpoints: [rangeCheckpoint({ state: 'pending' })],
      reviewCheckpointsState: 'loaded',
      reviewCoverage: [reviewCoverage({ status: 'partial', unreviewed_commits: 1 })],
      reviewCoverageState: 'loaded',
    })
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    expect(quality?.status).not.toBe('done')
    expect(quality?.summary).not.toMatch(/Range review passed/)
  })

  it('keeps Done plus durable range pass as quality complete', () => {
    const journey = deriveJourney({
      ...empty,
      task: task('done'),
      coordination: overview({
        lifecycle: { ...overview().lifecycle, state: 'done' },
        latest_plan: materializedRangePlan(),
      }),
      workUnits: [workUnit({ status: 'completed' })],
      reviewCheckpoints: [rangeCheckpoint()],
      reviewCheckpointsState: 'loaded',
      reviewCoverage: [reviewCoverage()],
      reviewCoverageState: 'loaded',
    })
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    expect(quality?.status).toBe('done')
    expect(quality?.summary).toBe('Range review passed')
    expect(quality?.detail).toMatch(/Task lifecycle is also done/)
  })

  it('keeps real review-line state ahead of materialized range checkpoint copy', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({ latest_plan: materializedRangePlan() }),
      workUnits: [workUnit({ status: 'completed' })],
      reviewLines: [reviewLine({ revision: 2, latest_verdict: 'request_changes' })],
    })
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    expect(quality?.status).toBe('current')
    expect(quality?.summary).toMatch(/Review revision 2/)
    expect(quality?.detail).not.toMatch(/Automatic independent checkpoint review/)
  })

  it('shows a correction round while the exact result waits for an independent review', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview(),
      workUnits: [workUnit({ status: 'completed' })],
      reviewLines: [reviewLine({ revision: 2, latest_verdict: 'request_changes' })],
    })
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    expect(quality?.status).toBe('current')
    expect(quality?.summary).toMatch(/Review revision 2/)
  })

  it('treats a passing ReviewReport as quality complete even without a repository Artifact', () => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview(),
      workUnits: [workUnit({ status: 'completed' })],
      reviewLines: [reviewLine({ revision: 2, latest_verdict: 'pass' })],
    })
    expect(journey.stages.find((stage) => stage.id === 'quality')?.status).toBe('done')
  })

  it('marks delivery complete only on the aggregate TaskLifecycle', () => {
    const journey = deriveJourney({
      ...empty,
      task: task('done'),
      coordination: overview({
        lifecycle: {
          ...overview().lifecycle,
          state: 'done',
        },
        dispatch: {
          ...overview().dispatch,
          state: 'cancelled',
        },
      }),
      qualityRequests: [quality()],
    })
    expect(journey.stages.find((stage) => stage.id === 'delivery')?.status).toBe('done')
    expect(journey.nextOwner).toBe('Nobody')
    expect(journey.escalatedToHuman).toBe(false)
    expect(journey.nextSummary).toMatch(/Task is done/i)
  })

  it.each([
    ['loading' as const, /Loading WorkUnits/, /does not infer that work is missing/i],
    ['error' as const, /could not be loaded/, /Retry the WorkUnit query/i],
  ])('does not project an empty Task while WorkUnits are %s', (state, summary, detail) => {
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview(),
      workUnitsState: state,
    })
    const execution = journey.stages.find((stage) => stage.id === 'execution')
    const quality = journey.stages.find((stage) => stage.id === 'quality')
    const delivery = journey.stages.find((stage) => stage.id === 'delivery')

    expect(execution?.summary).toMatch(summary)
    expect(execution?.summary).not.toMatch(/No (current )?WorkUnit exists/i)
    expect(execution?.detail).toMatch(detail)
    expect(quality?.summary).not.toMatch(/Nothing to review yet/i)
    expect(delivery?.summary).toMatch(/waits for WorkUnits/i)
  })

  it('keeps a typed continuation out of the WorkUnit-plan narrative', () => {
    const resume = {
      ...requestBase(),
      kind: 'human_decision_resume' as const,
      state: 'requested' as const,
      resumes_request_id: 'request-0',
    }
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({ latest_request: resume }),
      workUnitsState: 'loaded',
    })
    const plan = journey.stages.find((stage) => stage.id === 'plan')
    expect(plan?.summary).toMatch(/continuation is queued/i)
    expect(plan?.detail).toMatch(/does not prepare a new WorkUnit plan/i)
    expect(plan?.summary).not.toMatch(/preparing a plan/i)
    expect(journey.nextSummary).toMatch(/continuation is queued/i)
  })

  it('keeps ready-to-merge lifecycle ahead of stale quality escalation', () => {
    const journey = deriveJourney({
      ...empty,
      task: task('ready_to_merge'),
      coordination: overview({
        lifecycle: {
          ...overview().lifecycle,
          state: 'ready_to_merge',
        },
      }),
      qualityRequests: [quality()],
    })

    expect(journey.escalatedToHuman).toBe(false)
    expect(journey.nextSummary).toMatch(/ready for integration/i)
    expect(journey.stages.find((stage) => stage.id === 'delivery')?.summary).toMatch(
      /Ready for integration/,
    )
  })

  it('prioritizes an actual correction worker while a held P1 stays open without a pending question', () => {
    const heldP1 = reviewFinding('p1-held', {
      report_artifact_id: 'prior-review-report',
      title: 'Authorization P1 remains open',
    })
    const currentP2 = reviewFinding('p2-current', {
      severity: 'P2',
      disposition: 'correct',
      correction_work_unit_ids: ['correction-1'],
    })
    const correction = workUnit({
      id: 'correction-1',
      title: 'Correct range findings: P2',
      provenance: { kind: 'artifact', id: 'review-report-1' },
      readiness: {
        ...workUnit().readiness,
        active_execution_ids: ['correction-execution-1'],
      },
    })
    const keepOpen = humanDecision('decision-keep-open', {
      state: 'answered',
      answered_option_id: 'keep_open',
      answered_by_user_id: 'user-1',
      answered_at: '2026-12-04T10:00:00Z',
      evidence_links: [
        { kind: 'review_report', id: 'prior-review-report', digest: 'c'.repeat(64) },
      ],
    })
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
        latest_request: requestBase({
          kind: 'review_findings',
          state: 'triaged',
          execution_id: 'coordinator-execution-1',
          review_report_artifact_id: 'review-report-1',
          review_report_digest: 'a'.repeat(64),
          review_producer_execution_id: 'reviewer-execution-1',
        }),
        review_triage: [
          {
            review_report_artifact_id: 'review-report-1',
            execution_id: 'coordinator-execution-1',
            disposition: 'human',
            reviewed_repo_id: 'repo-1',
            retained_hold_finding_ids: ['p1-held'],
            rationale: 'Mixed findings.',
            instructions: '',
            review_work_unit_id: null,
            created_at: '',
          },
        ],
      }),
      workUnits: [correction],
      workUnitsState: 'loaded',
      reviewFindings: [heldP1, currentP2],
      reviewFindingsState: 'loaded',
      humanDecisions: [keepOpen],
      humanDecisionsState: 'loaded',
    })

    expect(journey.escalatedToHuman).toBe(false)
    expect(journey.nextSummary).toMatch(/Local correction work is running/)
    expect(journey.nextSummary).toMatch(/held findings remain open/)
    expect(journey.activeActors).toHaveLength(1)
    expect(journey.blockers.join(' ')).toMatch(/p1-held/)
    expect(journey.blockers.join(' ')).not.toMatch(/You must decide/)
    expect(journey.stages.find((stage) => stage.id === 'quality')?.detail).toMatch(
      /block review coverage/i,
    )
  })

  it('keeps the active correction worker first while a Human question is also pending', () => {
    const openP1 = reviewFinding('p1-actionable')
    const currentP2 = reviewFinding('p2-current', {
      severity: 'P2',
      disposition: 'correct',
      correction_work_unit_ids: ['correction-1'],
    })
    const correction = workUnit({
      id: 'correction-1',
      provenance: { kind: 'artifact', id: 'review-report-1' },
      readiness: {
        ...workUnit().readiness,
        active_execution_ids: ['correction-execution-1'],
      },
    })
    const journey = deriveJourney({
      ...empty,
      task: task(),
      coordination: overview({
        latest_request: requestBase({
          kind: 'review_findings',
          state: 'triaged',
          execution_id: 'coordinator-execution-1',
          review_report_artifact_id: 'review-report-1',
          review_report_digest: 'a'.repeat(64),
          review_producer_execution_id: 'reviewer-execution-1',
        }),
        review_triage: [
          {
            review_report_artifact_id: 'review-report-1',
            execution_id: 'coordinator-execution-1',
            disposition: 'human',
            reviewed_repo_id: 'repo-1',
            retained_hold_finding_ids: ['p1-held'],
            rationale: 'Mixed findings.',
            instructions: '',
            review_work_unit_id: null,
            created_at: '',
          },
        ],
      }),
      workUnits: [correction],
      workUnitsState: 'loaded',
      reviewFindings: [openP1, currentP2],
      reviewFindingsState: 'loaded',
      humanDecisions: [humanDecision('decision-pending')],
      humanDecisionsState: 'loaded',
    })

    expect(journey.escalatedToHuman).toBe(true)
    expect(journey.nextOwner).toBe('Team and You')
    expect(journey.nextSummary).toMatch(/Local correction work is running/)
    expect(journey.nextSummary).toMatch(/Human decision is also open/)
    expect(journey.nextDetail).toMatch(/does not create, pass, or replace/)
    expect(journey.activeActors).toHaveLength(1)
    expect(journey.blockers.join(' ')).toMatch(/decision-pending/)
    expect(journey.blockers.join(' ')).toMatch(/p1-actionable/)
  })
})
