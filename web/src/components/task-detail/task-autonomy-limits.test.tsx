import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import type { ComponentProps } from 'react'
import { TaskAutonomyLimitsPanel } from './task-autonomy-limits'

const api = vi.hoisted(() => ({ fetch: vi.fn() }))
vi.mock('@/api/client', () => ({ apiFetch: api.fetch }))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))
const limits = {
  version: 3,
  max_turns: 32,
  max_rework_rounds: 16,
  max_quality_requests: 64,
  max_route_requests: 16,
}
function show(
  canManage: boolean,
  extra: Partial<Omit<ComponentProps<typeof TaskAutonomyLimitsPanel>, 'projectId' | 'taskId'>> = {},
) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <TaskAutonomyLimitsPanel
        taskId="task-1"
        canManage={canManage}
        compact
        usedTurns={32}
        {...extra}
      />
    </QueryClientProvider>,
  )
}

afterEach(() => vi.clearAllMocks())
describe('compact coordinator budget action', () => {
  it('only extends turns after an explicit click and preserves the other current limits', async () => {
    api.fetch.mockImplementation((_path: string, init?: RequestInit) =>
      Promise.resolve(init?.method === 'PUT' ? { ...limits, version: 4, max_turns: 96 } : limits),
    )
    show(true)
    const button = await screen.findByRole('button', {
      name: 'Authorize 64 extra coordinator turns',
    })
    expect(screen.getByText(/32 \/ 32/)).toBeTruthy()
    expect(api.fetch.mock.calls.every(([, options]) => options?.method !== 'PUT')).toBe(true)
    fireEvent.click(button)
    await waitFor(() =>
      expect(api.fetch.mock.calls.some(([, options]) => options?.method === 'PUT')).toBe(true),
    )
    const call = api.fetch.mock.calls.find(([, options]) => options?.method === 'PUT')!
    expect(call[0]).toBe('/tasks/task-1/coordination/limits')
    const body = JSON.parse(call[1].body as string)
    expect(body.expected_version).toBe(3)
    expect(body.limits).toEqual({ ...limits, max_turns: 96 })
    expect(body.reason).toBeTruthy()
    expect(body.idempotency_key).toBeTruthy()
    expect(api.fetch.mock.calls.filter(([, options]) => options?.method === 'PUT')).toHaveLength(1)
  })

  it('shows the restriction without an enabled extension action for a non-owner', async () => {
    api.fetch.mockResolvedValue(limits)
    show(false)
    await screen.findByText('A Project owner or administrator can change these limits.')
    expect(
      screen.queryByRole('button', { name: 'Authorize 64 extra coordinator turns' }),
    ).toBeNull()
    expect(api.fetch.mock.calls.every(([, options]) => options?.method !== 'PUT')).toBe(true)
  })
  it.each(['loading', 'error'] as const)(
    'distinguishes %s membership from a proven lack of permission',
    async (authorityState) => {
      api.fetch.mockResolvedValue(limits)
      const retry = vi.fn()
      show(true, { authorityState, onRetryAuthority: retry })
      if (authorityState === 'loading')
        await screen.findByText('Checking your permission to change limits…')
      else {
        await screen.findByText('Your project permissions could not be loaded.')
        fireEvent.click(screen.getByRole('button', { name: 'Retry permission check' }))
        expect(retry).toHaveBeenCalledTimes(1)
      }
      expect(
        screen.queryByText('A Project owner or administrator can change these limits.'),
      ).toBeNull()
      expect(
        screen.queryByRole('button', { name: 'Authorize 64 extra coordinator turns' }),
      ).toBeNull()
      expect(api.fetch.mock.calls.every(([, options]) => options?.method !== 'PUT')).toBe(true)
    },
  )

  it('renders cached limits truthfully before effects initialize the editing draft', () => {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    client.setQueryData(['task-autonomy-limits', 'task-1'], limits)
    const html = renderToStaticMarkup(
      <QueryClientProvider client={client}>
        <TaskAutonomyLimitsPanel taskId="task-1" canManage compact usedTurns={32} />
      </QueryClientProvider>,
    )
    expect(html).toContain('Limit reached. Human authorization is required.')
    expect(html).toContain('Authorize 64 extra coordinator turns')
    expect(html).not.toContain('Autonomy limits are unavailable')
  })
})
