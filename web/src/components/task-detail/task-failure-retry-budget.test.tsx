import { render, screen } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { describe, expect, it, vi } from 'vitest'
import { TaskFailureRetryBudget } from './task-failure-retry-budget'
const api = vi.hoisted(() => ({ fetch: vi.fn() }))
vi.mock('@/api/client', () => ({ apiFetch: api.fetch }))
function show() {
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <TaskFailureRetryBudget taskId="task" />
    </QueryClientProvider>,
  )
}
describe('failure retry visibility', () => {
  it('distinguishes a larger default from an already exhausted historical series', async () => {
    api.fetch.mockResolvedValue({
      policy_version: 4,
      budgets: [
        {
          failure_kind: 'execution_failed',
          consumed: 5,
          retry_budget: 32,
          retry_epoch: 1,
          pending_exhaustions: 1,
        },
      ],
      report_repairs: [],
    })
    show()
    await screen.findByText('5 / 32')
    screen.getByText(/Hay un agotamiento registrado/)
    screen.getByRole('button', { name: 'Abrir recuperación de reintentos agotados' })
    expect(api.fetch.mock.calls.every(([, options]) => !options?.method)).toBe(true)
  })
  it('shows coordinator ownership of report repair without claiming a passing report', async () => {
    api.fetch.mockResolvedValue({
      budgets: [],
      report_repairs: [
        {
          source_execution_id: 'failed',
          work_unit_id: 'review',
          checkpoint_id: 'checkpoint',
          state: 'authorized',
          validation_error: 'severity must be P0/P1/P2/P3',
        },
      ],
    })
    show()
    await screen.findByText('Corrección del informe autorizada; el revisor está en cola')
    screen.getByText('severity must be P0/P1/P2/P3')
    expect(screen.queryByText(/review passed/i)).toBeNull()
  })
})
