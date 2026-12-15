import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { WorkUnitNavigator, workUnitState } from './work-unit-navigator'
import type { WorkUnitDependencyResponse, WorkUnitResponse } from '@/types/generated'

const api = vi.hoisted(() => ({ fetch: vi.fn() }))
vi.mock('@/api/client', () => ({ apiFetch: api.fetch }))

function unit(id: string, patch: Partial<WorkUnitResponse> = {}): WorkUnitResponse {
  return {
    id,
    title: `Work ${id}`,
    status: 'open',
    role: 'implementer',
    assigned_actor: null,
    readiness: {
      runnable: false,
      ready_for_allocation: true,
      active_execution_ids: [],
      unsatisfied_dependency_ids: [],
      awaiting_integration: false,
      awaiting_acceptance: false,
      awaiting_review_approval: false,
    },
    ...patch,
  } as WorkUnitResponse
}
function edge(from: string, to: string): WorkUnitDependencyResponse {
  return { work_unit_id: to, depends_on_work_unit_id: from, satisfied: false, created_at: '' }
}
function show(units: WorkUnitResponse[]) {
  const select = vi.fn()
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <WorkUnitNavigator
        units={units}
        selectedId="d"
        onSelect={select}
        actorLabel={() => 'Unassigned'}
      />
    </QueryClientProvider>,
  )
  return select
}
beforeEach(() => {
  api.fetch.mockReset()
})
describe('WorkUnit navigation and declared dependencies', () => {
  it('distinguishes confirmed redundant corrections from ordinary cancellation', () => {
    expect(workUnitState(unit('a', { status: 'cancelled' }))).toBe('Cancelled')
    expect(workUnitState(unit('b', { status: 'cancelled', retired_by_review: true }))).toBe(
      'Already fixed · no run needed',
    )
    expect(workUnitState(unit('c', { retired_by_review: true }))).toBe('Actor required')
  })
  it('uses the Task dependency snapshot without per-unit requests', async () => {
    show([unit('a', { dependencies: [] }), unit('b', { dependencies: [edge('a', 'b')] })])
    const graph = await screen.findByRole('region', { name: 'WorkUnit dependency graph' })
    expect(graph.querySelector('[data-work-unit-edge="a:b"]')).toBeTruthy()
    expect(api.fetch).not.toHaveBeenCalled()
  })
  it('draws a diamond with completed prerequisites, keeps declared direction, and selects existing work without writes', async () => {
    const edges = [edge('a', 'b'), edge('a', 'c'), edge('b', 'd'), edge('c', 'd')]
    api.fetch.mockImplementation((path: string) =>
      Promise.resolve(
        edges.filter((item) => path === `/work-units/${item.work_unit_id}/dependencies`),
      ),
    )
    const select = show([
      unit('a', { status: 'completed' }),
      unit('b'),
      unit('c'),
      unit('d'),
      unit('history', { status: 'cancelled' }),
    ])
    const graph = await screen.findByRole('region', { name: 'WorkUnit dependency graph' })
    expect(graph.querySelectorAll('[data-work-unit-edge]')).toHaveLength(4)
    expect(graph.querySelector('[data-work-unit-edge="a:b"]')).toBeTruthy()
    expect(within(graph).getByRole('button', { name: /Work a/ })).toBeTruthy()
    expect(
      within(screen.getByRole('list', { name: 'WorkUnit list' })).queryByRole('button', {
        name: /Work a/,
      }),
    ).toBeNull()
    fireEvent.click(within(graph).getByRole('button', { name: /Work b/ }))
    expect(select).toHaveBeenCalledWith('b')
    expect(api.fetch.mock.calls.every(([, options]) => !options?.method)).toBe(true)
    fireEvent.change(screen.getByRole('textbox', { name: 'Find a WorkUnit' }), {
      target: { value: 'Work c' },
    })
    expect(
      within(screen.getByRole('list', { name: 'WorkUnit list' })).getAllByRole('button'),
    ).toHaveLength(1)
  })
  it('does not turn a parent/child relation into a dependency', async () => {
    api.fetch.mockResolvedValue([])
    show([unit('a'), unit('b', { parent_work_unit_id: 'a' })])
    const graph = await screen.findByRole('region', { name: 'WorkUnit dependency graph' })
    expect(graph.querySelectorAll('[data-work-unit-edge]')).toHaveLength(0)
  })
  it('keeps graph errors visible and retries reads without inventing an empty graph', async () => {
    api.fetch.mockRejectedValueOnce(new Error('offline')).mockResolvedValue([])
    show([unit('a')])
    await screen.findByRole('alert')
    expect(screen.queryByRole('region', { name: 'WorkUnit dependency graph' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Retry dependencies' }))
    await screen.findByRole('region', { name: 'WorkUnit dependency graph' })
  })
  it('reports cyclic records instead of suggesting an execution order', async () => {
    api.fetch.mockImplementation((path: string) =>
      Promise.resolve(path.includes('/a/') ? [edge('b', 'a')] : [edge('a', 'b')]),
    )
    show([unit('a'), unit('b')])
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('cycle'))
    expect(screen.queryByRole('region', { name: 'WorkUnit dependency graph' })).toBeNull()
  })
  it('shows the running Actor and scope, expands accessibly and focuses active work with prerequisites', async () => {
    api.fetch.mockImplementation((path: string) =>
      Promise.resolve(path.includes('/live/') ? [edge('done', 'live')] : []),
    )
    const live = unit('live', {
      title: 'Repair identity evidence',
      assigned_actor: { kind: 'agent', id: 'agent-1' },
    })
    live.readiness = { ...live.readiness, active_execution_ids: ['execution-live'] }
    const select = vi.fn()
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={client}>
        <WorkUnitNavigator
          units={[unit('done', { status: 'completed' }), live, unit('waiting')]}
          selectedId="live"
          onSelect={select}
          actorLabel={(item) => (item.assigned_actor ? 'DeepSeek' : 'Unassigned')}
        />
      </QueryClientProvider>,
    )
    const activity = screen.getByLabelText('Team activity')
    expect(within(activity).getByText('DeepSeek')).toBeTruthy()
    expect(within(activity).getByText('Repair identity evidence')).toBeTruthy()
    await screen.findByRole('region', { name: 'WorkUnit dependency graph' })
    fireEvent.click(screen.getByRole('button', { name: 'Open team graph' }))
    const dialog = screen.getByRole('dialog', { name: 'Team work graph' })
    fireEvent.click(within(dialog).getByRole('button', { name: 'Focus active work' }))
    const graph = within(dialog).getByRole('region', { name: 'WorkUnit dependency graph' })
    expect(within(graph).getByRole('button', { name: /Work done/ })).toBeTruthy()
    expect(within(graph).queryByRole('button', { name: /Work waiting/ })).toBeNull()
    expect(graph.querySelector('[data-work-state="Running"]')).toBeTruthy()
    fireEvent.click(within(graph).getByRole('button', { name: /Repair identity evidence/ }))
    expect(select).toHaveBeenCalledWith('live')
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(api.fetch.mock.calls.every(([, options]) => !options?.method)).toBe(true)
  })
})
