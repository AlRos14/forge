import { render, screen, fireEvent } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { describe, expect, it, vi } from 'vitest'
import type {
  AgentResponse,
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  TaskCoordinationOverviewResponse,
  WorkUnitResponse,
} from '@/types/generated'
import { TaskReviewCoveragePanel } from './task-review-coverage-panel'
const data = vi.hoisted(() => ({ running: true }))
vi.mock('@/components/repository-identity', () => ({
  RepositoryIdentity: () => <span>Backend repository</span>,
}))
vi.mock('@/api/hooks', () => ({
  useTaskReviewPolicyQuery: () => ({ data: {} }),
  useTaskReviewCoverageQuery: () => ({
    data: {
      repositories: [
        {
          repo_id: 'repo',
          status: 'in_review',
          candidate_commit: 'head',
          waiting_work_unit_ids: ['dependent-1', 'dependent-2'],
          open_findings: { p0: 0, p1: 1 },
          ranges: [],
        } as unknown as RepoReviewCoverageResponse,
      ],
    },
  }),
  useTaskReviewCheckpointsQuery: () => ({
    data: {
      items: [
        {
          id: 'current',
          repo_id: 'repo',
          head_commit: 'head',
          state: 'in_review',
          review_work_unit_ids: ['reviewer-work'],
          created_at: '2026-12-14',
        } as ReviewCheckpointResponse,
      ],
    },
  }),
}))
function show() {
  const open = vi.fn()
  const units = [
    ...['null claims', 'RSA key'].map((title, index) => ({
      id: `result-${index}`,
      title,
      repository_ids: ['repo'],
      readiness: { active_execution_ids: [] },
    })),
    {
      id: 'reviewer-work',
      assigned_actor: { kind: 'agent', id: 'reviewer' },
      readiness: { active_execution_ids: data.running ? ['execution'] : [] },
    },
  ] as WorkUnitResponse[]
  render(
    <QueryClientProvider client={new QueryClient()}>
      <TaskReviewCoveragePanel
        taskId="task"
        workUnits={units}
        agents={[{ id: 'reviewer', name: 'Sol reviewer', executor_type: 'codex' } as AgentResponse]}
        coordination={
          {
            blockers: ['0', '1'].map((index) => ({
              code: 'integration.recovery.reviewing',
              work_unit_id: `result-${index}`,
              repo_id: 'repo',
              message: 'Integración pendiente de revisión',
              task_role_id: null,
              actor_ref: null,
            })),
          } as TaskCoordinationOverviewResponse
        }
        onOpenWorkUnit={open}
      />
    </QueryClientProvider>,
  )
  return open
}
describe('review coverage explanation', () => {
  it('shows one review, its two results, actual reviewer and a direct work link', () => {
    data.running = true
    const open = show()
    screen.getByText('Independent review is running')
    screen.getByText('One checkpoint covers 2 recovered result(s):')
    screen.getByText('null claims')
    screen.getByText('RSA key')
    screen.getByText('Sol reviewer')
    screen.getByText(/2 work items need a current passing review/)
    fireEvent.click(screen.getByRole('button', { name: 'Open reviewer work and activity' }))
    expect(open).toHaveBeenCalledWith('reviewer-work')
  })
  it('does not claim the reviewer is running from checkpoint state alone', () => {
    data.running = false
    show()
    screen.getByText('Independent review is waiting to start')
    expect(screen.queryByText('Independent review is running')).toBeNull()
  })
})
