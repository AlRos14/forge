import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { CoordinatorAvailabilityRecoveryPanel } from './coordinator-availability-recovery-panel'
import type { CoordinatorAvailabilityRetryResponse } from '@/types/generated/bindings/CoordinatorAvailabilityRetryResponse'
const api = vi.hoisted(() => ({ fetch: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  apiFetch: api.fetch,
}))
const status: CoordinatorAvailabilityRetryResponse = {
  task_id: 'task-1',
  execution_id: 'failed-coordinator',
  wake_id: 'wake-1',
  task_version: 8,
  lifecycle_version: 8,
  wake_version: 4,
  authorization_version: 4,
  retry_at: '2099-01-01T00:00:00Z',
  can_retry_now: true,
  reason: null,
}
function show() {
  render(
    <QueryClientProvider
      client={
        new QueryClient({
          defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
        })
      }
    >
      <CoordinatorAvailabilityRecoveryPanel taskId="task-1" />
    </QueryClientProvider>,
  )
}
beforeEach(() => api.fetch.mockReset())
describe('coordinator quota recovery', () => {
  it('only reads on render and preserves an exact intent after an uncertain HTTP response', async () => {
    let posts = 0
    api.fetch.mockImplementation((_path: string, init?: RequestInit) => {
      if (!init?.method) return Promise.resolve(status)
      posts += 1
      return posts === 1 ? Promise.reject(new Error('response lost')) : Promise.resolve(undefined)
    })
    show()
    const button = await screen.findByRole('button', { name: 'Retry coordinator now' })
    expect(api.fetch.mock.calls.every(([, init]) => !init?.method)).toBe(true)
    fireEvent.click(button)
    await screen.findByText('response lost')
    fireEvent.click(button)
    await waitFor(() =>
      expect(api.fetch.mock.calls.filter(([, init]) => init?.method === 'POST')).toHaveLength(2),
    )
    const bodies = api.fetch.mock.calls
      .filter(([, init]) => init?.method === 'POST')
      .map(([, init]) => JSON.parse(init.body as string))
    expect(bodies[0]).toEqual(bodies[1])
    expect(bodies[0]).toMatchObject({
      execution_id: 'failed-coordinator',
      wake_id: 'wake-1',
      expected_wake_version: 4,
      expected_authorization_version: 4,
    })
    expect(bodies[0]).not.toHaveProperty('availability_probe')
    expect(bodies[0]).not.toHaveProperty('work_unit_id')
  })
  it('shows current blockers with the manual action disabled', async () => {
    api.fetch.mockResolvedValue({
      ...status,
      can_retry_now: false,
      reason: 'Task dispatch must be running',
    })
    show()
    expect(
      ((await screen.findByRole('button', { name: 'Retry coordinator now' })) as HTMLButtonElement)
        .disabled,
    ).toBe(true)
    expect(screen.getByText('Task dispatch must be running')).toBeTruthy()
  })
  it('does not present a stale action when no coordinator failure remains', async () => {
    api.fetch.mockResolvedValue(null)
    show()
    await waitFor(() => expect(api.fetch).toHaveBeenCalled())
    expect(screen.queryByRole('button', { name: 'Retry coordinator now' })).toBeNull()
  })
})
