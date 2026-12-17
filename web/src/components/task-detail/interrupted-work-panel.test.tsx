import '@/lib/i18n'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { ReactNode } from 'react'
import type {
  Agent,
  Execution,
  Task,
  TaskLaunchPreflightResponse,
  WorkUnitResponse,
} from '@/types/generated'
import { InterruptedWorkPanel } from './interrupted-work-panel'
import { recoveryTargets } from './interrupted-work'

const api = vi.hoisted(() => vi.fn())
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  apiFetch: api,
}))
vi.mock('@tanstack/react-router', () => ({
  Link: ({ children }: { children: ReactNode }) => <a>{children}</a>,
}))

function fixture() {
  const agents = ['Review', 'Implementation'].map((name, i) => ({
    name,
    id: 'agent-' + i,
    owner_id: 'me',
    paused: false,
  })) as Agent[]
  const units = agents.map((a, i) => ({
    id: 'unit-' + i,
    task_id: 'task',
    role: a.name,
    status: 'open',
    title: a.name,
    version: 2 + i,
    assigned_actor: { kind: 'agent', id: a.id },
    readiness: { active_execution_ids: [] },
  })) as unknown as WorkUnitResponse[]
  const history = units.map((u, i) => ({
    id: 'old-' + i,
    task_id: 'task',
    role: u.role,
    status: 'cancelled',
    stop_reason: 'crash_recovery',
    resume_policy: 'manual',
    actor_ref: u.assigned_actor,
    work_unit_id: u.id,
    work_unit_version: u.version,
    parent_execution_id: null,
  })) as Execution[]
  const task = {
    id: 'task',
    version: 25,
    project_id: 'project',
    lifecycle: { state: 'blocked', reason_kind: 'recovery_target_ambiguous', version: 18 },
    task_roles: units.map((u) => ({
      task_id: 'task',
      role: u.role,
      members: [{ status: 'active', actor_ref: u.assigned_actor }],
    })),
  } as Task
  const dispatch = {
    task_id: task.id,
    task_version: 25,
    lifecycle: task.lifecycle,
    dispatch: { state: 'running' },
    work_units: units.map((u) => ({ work_unit_id: u.id, state: 'awaiting_recovery' })),
  } as TaskLaunchPreflightResponse
  return {
    task,
    dispatch,
    history,
    agents,
    units,
    userId: 'me',
    loading: false,
    failed: false,
    hasMore: false,
    loadingMore: false,
    loadMore: vi.fn(),
    refresh: vi.fn().mockResolvedValue(null),
  }
}

function show(props = fixture()) {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <InterruptedWorkPanel {...props} />
    </QueryClientProvider>,
  )
  return props
}

const child = (n: number) => ({
  id: 'child-' + n,
  task_id: 'task',
  parent_execution_id: 'old-' + n,
  work_unit_id: 'unit-' + n,
})
const updated = { id: 'task', version: 26, lifecycle: { state: 'active', version: 19 } }

describe('Interrupted work', () => {
  beforeEach(() => {
    api.mockReset()
  })
  it('only submits the displayed parents on explicit selection and refreshes versions in order', async () => {
    api
      .mockResolvedValueOnce(child(0))
      .mockResolvedValueOnce(updated)
      .mockResolvedValueOnce(child(1))
    const { refresh } = show()
    expect(api).not.toHaveBeenCalled()
    const group = screen.getByRole('button', { name: 'Recover these 2 items' })
    fireEvent.click(group)
    fireEvent.click(group)
    await waitFor(() => expect(refresh).toHaveBeenCalledTimes(1))
    expect(api.mock.calls.map(([url]) => url)).toEqual([
      '/tasks/task/executions/old-0/recovery',
      '/tasks/task',
      '/tasks/task/executions/old-1/recovery',
    ])
    for (const [index, n] of [
      [0, 0],
      [2, 1],
    ]) {
      const req = api.mock.calls[index][1]
      expect(req.method).toBe('POST')
      expect(JSON.parse(req.body)).toEqual({
        work_unit_id: 'unit-' + n,
        expected_task_version: 25 + n,
        expected_lifecycle_version: 18 + n,
        expected_work_unit_version: 2 + n,
        idempotency_key: expect.any(String),
      })
    }
    expect(screen.queryByRole('button', { name: /Recover ·/ })).toBeNull()
  })
  it('selects one exact work item and leaves its sibling available', async () => {
    api.mockResolvedValueOnce(child(1))
    const { refresh } = show()
    fireEvent.click(screen.getByRole('button', { name: 'Recover · Implementation' }))
    await waitFor(() => expect(refresh).toHaveBeenCalledTimes(1))
    expect(api).toHaveBeenCalledTimes(1)
    expect(api.mock.calls[0][0]).toContain('/old-1/recovery')
    expect(screen.getByRole('button', { name: 'Recover · Review' })).toBeTruthy()
  })
  it('does not repeat an accepted request or retry a conflict automatically', async () => {
    api
      .mockResolvedValueOnce(child(0))
      .mockResolvedValueOnce(updated)
      .mockRejectedValueOnce(new Error('Version conflict'))
    show()
    fireEvent.click(screen.getByRole('button', { name: 'Recover these 2 items' }))
    expect((await screen.findByRole('alert')).textContent).toContain('Version conflict')
    expect(api).toHaveBeenCalledTimes(3)
    expect(screen.queryByRole('button', { name: 'Recover · Review' })).toBeNull()
  })
  it('does not offer manual recovery for a newer attempt, changed assignment, stale version or auto recovery', () => {
    const { task, dispatch, history, agents, units } = fixture()
    const candidates = () => recoveryTargets(task, dispatch, units, history, agents, 'me')
    history[0].resume_policy = 'auto'
    units[1].version++
    expect(candidates()).toHaveLength(0)
    units[1].version--
    expect(candidates()).toHaveLength(1)
    history.unshift({ ...history[1], id: 'next', status: 'running', parent_execution_id: 'old-1' })
    expect(candidates()).toHaveLength(0)
    history.shift()
    units[1].assigned_actor = units[0].assigned_actor
    expect(candidates()).toHaveLength(0)
    expect(recoveryTargets(task, dispatch, units, history, agents, 'viewer')).toHaveLength(0)
  })
  it('stops the batch if a different task change intervenes after the first recovery', async () => {
    api.mockResolvedValueOnce(child(0)).mockResolvedValueOnce({ ...updated, version: 27 })
    show()
    fireEvent.click(screen.getByRole('button', { name: 'Recover these 2 items' }))
    expect((await screen.findByRole('alert')).textContent).toContain('The task changed')
    expect(api).toHaveBeenCalledTimes(2)
  })
  it('offers older activity instead of guessing when the relevant page is missing', () => {
    const props = show({ ...fixture(), history: [], hasMore: true })
    fireEvent.click(screen.getByRole('button', { name: 'Check earlier attempts' }))
    expect(props.loadMore).toHaveBeenCalledOnce()
    expect(api).not.toHaveBeenCalled()
  })
})
