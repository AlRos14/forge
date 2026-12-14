import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { expect, it, vi } from 'vitest'
import { ReviewPolicyEditor } from './review-policy-editor'

const api = vi.hoisted(() => ({ fetch: vi.fn() }))
vi.mock('@/api/client', () => ({ apiFetch: api.fetch }))

it('saves 128 checkpoints and rejects a value above the supported ceiling', async () => {
  api.fetch.mockResolvedValue({
    policy: {
      revision: 3,
      policy: {
        schema_version: 1,
        risk_class: 'r2',
        coverage_required: true,
        trigger_mode: 'auto',
        reviewer_role: 'reviewer',
        required_reviewers: 1,
        require_human: false,
        size_threshold: { changed_lines: 800, changed_files: 25 },
        coordinator_may_request: true,
        max_checkpoints_per_repo: 64,
      },
    },
  })
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <ReviewPolicyEditor
        projectId="project"
        taskId="task"
        canManage
        reviewerRoles={['reviewer']}
      />
    </QueryClientProvider>,
  )
  const input = await screen.findByRole('spinbutton', {
    name: 'Maximum checkpoints per repository',
  })
  const save = screen.getByRole('button', { name: 'Save review policy' })
  fireEvent.change(input, { target: { value: '129' } })
  expect((save as HTMLButtonElement).disabled).toBe(true)
  fireEvent.change(input, { target: { value: '128' } })
  expect((save as HTMLButtonElement).disabled).toBe(false)
  fireEvent.click(save)
  await waitFor(() =>
    expect(api.fetch.mock.calls.some(([, options]) => options?.method === 'PUT')).toBe(true),
  )
  const [, options] = api.fetch.mock.calls.find(([, options]) => options?.method === 'PUT')!
  expect(JSON.parse(options.body)).toMatchObject({
    expected_revision: 3,
    policy: { max_checkpoints_per_repo: 128 },
  })
})
