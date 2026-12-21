import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ExecutionAvailabilityRetry } from './ExecutionAvailabilityRetry'
import type { ExecutionAvailabilityRetryResponse } from '@/types/generated/bindings/ExecutionAvailabilityRetryResponse'

const api = vi.hoisted(() => ({ fetch: vi.fn() }))
vi.mock('@/api/client', async (importOriginal) => ({
  ...await importOriginal<typeof import('@/api/client')>(), apiFetch: api.fetch,
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))

const eligible: ExecutionAvailabilityRetryResponse = {
  execution_id: 'failed-review', work_unit_id: 'review-unit', work_unit_version: 3,
  task_version: 5, lifecycle_version: 4, can_retry_now: true, is_current_failure: true,
  retry_at: '2099-01-01T00:00:00Z', reason: null,
}

function mount(status: ExecutionAvailabilityRetryResponse, failFirst = false) {
  let posts = 0
  api.fetch.mockImplementation((_url: string, init?: RequestInit) => {
    if (!init?.method) return Promise.resolve(status)
    posts += 1
    if (failFirst && posts === 1) return Promise.reject(new Error('response lost'))
    return Promise.resolve({ id: 'fresh-review', task_id: 'task-1' })
  })
  const onRetried = vi.fn()
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } })
  render(<QueryClientProvider client={client}><ExecutionAvailabilityRetry executionId="failed-review" onRetried={onRetried} /></QueryClientProvider>)
  return onRetried
}

beforeEach(() => { api.fetch.mockReset() })

describe('Execution availability recovery', () => {
  it('uses the exact server versions and keeps the key after an uncertain HTTP response', async () => {
    const onRetried = mount(eligible, true)
    const button = await screen.findByRole('button', { name: 'Retry now' })
    fireEvent.click(button)
    await waitFor(() => expect(api.fetch.mock.calls.filter(([, init]) => init?.method === 'POST')).toHaveLength(1))
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
    fireEvent.click(button)
    await waitFor(() => expect(onRetried).toHaveBeenCalled())
    const bodies = api.fetch.mock.calls.filter(([, init]) => init?.method === 'POST').map(([, init]) => JSON.parse(init.body as string))
    expect(bodies[0]).toEqual(bodies[1])
    expect(bodies[0]).toMatchObject({ expected_task_version: 5, expected_lifecycle_version: 4, expected_work_unit_version: 3 })
    expect(bodies[0]).not.toHaveProperty('availability_probe')
  })

  it('disables the action and explains current authority blockers', async () => {
    mount({ ...eligible, can_retry_now: false, reason: 'Task dispatch must be running' })
    expect((await screen.findByRole('button', { name: 'Retry now' }) as HTMLButtonElement).disabled).toBe(true)
    expect(screen.getByText('Task dispatch must be running')).toBeTruthy()
  })

  it('offers no quota action for an ordinary failure or a superseded attempt', async () => {
    mount({ ...eligible, can_retry_now: false, is_current_failure: false })
    await waitFor(() => expect(api.fetch).toHaveBeenCalled())
    expect(screen.queryByRole('button', { name: 'Retry now' })).toBeNull()
  })
})
