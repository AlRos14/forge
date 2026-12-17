import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { SavedTriageRecovery, TaskCoordinationRequestResponse } from '@/types/generated'
import { SavedTriageRecoveryPanel } from './saved-triage-recovery-panel'
const api = vi.hoisted(() => ({ fetch: vi.fn() }))
vi.mock('@/api/client', () => ({ apiFetch: api.fetch }))
const request = {
  id: 'request-1',
  kind: 'review_findings',
  state: 'failed',
  failure_code: 'coordination.plan_invalid',
  failure_message: 'conflict: range correction and recheck round budget is exhausted',
} as TaskCoordinationRequestResponse
const recovery: SavedTriageRecovery = {
  request_id: 'request-1',
  execution_id: 'execution-1',
  can_retry: true,
  applied: false,
  applying: false,
  reason: 'Apply exact saved output',
  task_version: 8,
  request_version: 4,
  limits_version: 3,
  previous_failure_code: null,
  previous_failure_message: null,
}
function show(current = request) {
  return render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <SavedTriageRecoveryPanel taskId="task-1" request={current} canManage />
    </QueryClientProvider>,
  )
}
beforeEach(() => api.fetch.mockReset())
describe('saved coordinator effect recovery', () => {
  it('does not retry or change limits on render; posts only the exact Human-reviewed versions', async () => {
    api.fetch.mockImplementation((_path: string, init?: RequestInit) =>
      Promise.resolve(init?.method === 'POST' ? {} : recovery),
    )
    show()
    const button = await screen.findByRole('button', { name: 'Apply saved coordinator decision' })
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
    expect(api.fetch.mock.calls.every(([, init]) => !init?.method)).toBe(true)
    fireEvent.click(button)
    await waitFor(() =>
      expect(api.fetch.mock.calls.some(([, init]) => init?.method === 'POST')).toBe(true),
    )
    const writes = api.fetch.mock.calls.filter(([, init]) => init?.method === 'POST')
    expect(writes).toHaveLength(1)
    expect(writes[0][0]).toBe('/tasks/task-1/coordination/requests/request-1/saved-effects')
    expect(JSON.parse(writes[0][1].body)).toMatchObject({
      expected_task_version: 8,
      expected_request_version: 4,
      expected_limits_version: 3,
      idempotency_key: expect.any(String),
    })
    expect(api.fetch.mock.calls.some(([path]) => path.endsWith('/coordination/requests'))).toBe(
      false,
    )
  })
  it('recovers a saved Human continuation without asking for the same answer or a budget change', async () => {
    api.fetch.mockImplementation((_path: string, init?: RequestInit) =>
      Promise.resolve(init?.method === 'POST' ? {} : recovery),
    )
    show({
      ...request,
      kind: 'human_decision_resume',
      failure_code: 'review_correction_owner_active',
      failure_message: 'a pending correction already owns a finding',
    })
    const button = await screen.findByRole('button', { name: 'Apply saved coordinator decision' })
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
    expect(screen.queryByRole('button', { name: 'Review correction budget' })).toBeNull()
    expect(api.fetch.mock.calls.every(([, init]) => !init?.method)).toBe(true)
    fireEvent.click(button)
    await waitFor(() =>
      expect(api.fetch.mock.calls.filter(([, init]) => init?.method === 'POST')).toHaveLength(1),
    )
    expect(api.fetch.mock.calls.every(([path]) => !path.includes('/answer'))).toBe(true)
  })
  it('keeps apply disabled when more correction authority is needed', async () => {
    api.fetch.mockResolvedValue({
      ...recovery,
      can_retry: false,
      reason: 'Authorize more correction rounds',
    })
    show()
    await screen.findByText('Authorize more correction rounds')
    expect(
      (
        screen.getByRole('button', {
          name: 'Apply saved coordinator decision',
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(true)
    expect(api.fetch.mock.calls.every(([, init]) => !init?.method)).toBe(true)
  })

  it('exposes an exact saved Human correction after a budget-policy failure', async () => {
    api.fetch.mockResolvedValue(recovery)
    show({
      ...request,
      kind: 'human_decision_resume',
      failure_code: 'review.correction_batch_rejected',
    })
    await screen.findByText('Apply exact saved output')
    expect(screen.getByRole('button', { name: 'Apply saved coordinator decision' })).toBeTruthy()
    expect(api.fetch.mock.calls.every(([, init]) => !init?.method)).toBe(true)
  })
})
