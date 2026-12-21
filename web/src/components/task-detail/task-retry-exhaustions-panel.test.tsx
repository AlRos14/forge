import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { expect, it, vi } from 'vitest'
import type { RetryExhaustionResponse, Task } from '@/types/generated'
import { TaskRetryExhaustionsPanel } from './task-retry-exhaustions-panel'

const api = vi.hoisted(() => ({ fetch: vi.fn() }))
vi.mock('@/api/client', () => ({ apiFetch: api.fetch }))

it('prepares, approves through the collaboration route, and applies the exact retry', async () => {
  let pending: RetryExhaustionResponse[] = [
    {
      id: 'receipt',
      failure_kind: 'execution_failed',
      failure_ref: 'failed-review',
      task_version: 9,
      action: 'retry_exhaustion_override:execution_failed:receipt',
      policy_ref: 'forge.task_retry_override',
      policy_version: 1,
      policy_digest: 'digest',
      proposal_id: null,
      proposal_version: null,
      decision_id: null,
    },
  ]
  api.fetch.mockImplementation(
    async (path: string, options?: { method?: string; body?: string }) => {
      if (!options?.method) return pending.map((item) => ({ ...item }))
      if (path === '/tasks/task/proposals') {
        pending = [{ ...pending[0], proposal_id: 'proposal', proposal_version: 1 }]
      } else if (path === '/tasks/task/collaboration/decisions') {
        expect(JSON.parse(options.body!)).toMatchObject({
          proposal_id: 'proposal',
          proposal_version: 1,
          outcome: 'approve',
          policy_ref: 'forge.task_retry_override',
          policy_version: 1,
          policy_digest: 'digest',
        })
        pending = [{ ...pending[0], decision_id: 'approved-decision' }]
      } else if (path === '/tasks/task/retry-exhaustions/receipt/apply') {
        expect(JSON.parse(options.body!)).toEqual({ decision_id: 'approved-decision' })
        pending = []
      } else throw new Error('Unexpected mutation route: ' + path)
      return {}
    },
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <TaskRetryExhaustionsPanel
        task={{ id: 'task', lifecycle: { state: 'blocked' } } as Task}
        canManage
      />
    </QueryClientProvider>,
  )
  fireEvent.change(await screen.findByRole('textbox', { name: 'Motivo de la excepción' }), {
    target: { value: 'Owner authorizes this exact retry after the Forge fix' },
  })
  fireEvent.click(await screen.findByRole('button', { name: 'Preparar propuesta de excepción' }))
  fireEvent.click(await screen.findByRole('button', { name: 'Aprobar esta excepción concreta' }))
  fireEvent.click(await screen.findByRole('button', { name: 'Aplicar la excepción aprobada' }))
  await waitFor(() =>
    expect(screen.queryByRole('region', { name: 'Excepciones de reintento' })).toBeNull(),
  )
  expect(
    api.fetch.mock.calls.filter(([, options]) => options?.method).map(([path]) => path),
  ).toEqual([
    '/tasks/task/proposals',
    '/tasks/task/collaboration/decisions',
    '/tasks/task/retry-exhaustions/receipt/apply',
  ])
})
