import { afterEach, describe, expect, it, vi } from 'vitest'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook, waitFor } from '@testing-library/react'
import { createElement, type ReactNode } from 'react'

import {
  getExecutionHookLogs,
  getExecutionLogs,
  useTaskReviewFindingsQuery,
  useTransitionTaskLifecycle,
} from './hooks'
import { qk } from './query-keys'
import { useAuthStore } from '@/stores/auth'

describe('execution log API helpers', () => {
  afterEach(() => {
    vi.restoreAllMocks()
    useAuthStore.getState().clearAuth()
    localStorage.clear()
  })

  it('loads execution logs through the authenticated API client', async () => {
    useAuthStore.setState({ accessToken: 'access-token', refreshToken: 'refresh-token' })
    const fetchMock = vi.spyOn(window, 'fetch').mockResolvedValue(
      new Response(JSON.stringify({ items: [], has_more: false, next_sequence: null }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    )

    await expect(getExecutionLogs('exec-1', { tail: 500 })).resolves.toEqual({
      items: [],
      has_more: false,
      next_sequence: null,
    })

    expect(fetchMock).toHaveBeenCalledTimes(1)
    const [url, init] = fetchMock.mock.calls[0]
    expect((url as URL).pathname).toBe('/api/v1/executions/exec-1/logs')
    expect((url as URL).searchParams.get('tail')).toBe('500')
    expect((init?.headers as Headers).get('authorization')).toBe('Bearer access-token')
  })

  it('loads hook logs without duplicating the API prefix', async () => {
    useAuthStore.setState({ accessToken: 'access-token', refreshToken: 'refresh-token' })
    const fetchMock = vi.spyOn(window, 'fetch').mockResolvedValue(
      new Response(JSON.stringify([]), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    )

    await expect(getExecutionHookLogs('exec-1')).resolves.toEqual([])

    expect(fetchMock).toHaveBeenCalledTimes(1)
    const [url, init] = fetchMock.mock.calls[0]
    expect((url as URL).pathname).toBe('/api/v1/executions/exec-1/hook-logs')
    expect((init?.headers as Headers).get('authorization')).toBe('Bearer access-token')
  })

  it('follows review finding cursors so decision details see the full ledger', async () => {
    useAuthStore.setState({ accessToken: 'access-token', refreshToken: 'refresh-token' })
    const pages = [
      { items: [{ id: 'finding-1' }], next_cursor: 'cursor-1' },
      { items: [{ id: 'finding-2' }], next_cursor: null },
    ]
    const fetchMock = vi.spyOn(window, 'fetch').mockImplementation(() => {
      const page = pages.shift()
      if (!page) throw new Error('unexpected review-findings request')
      return Promise.resolve(
        new Response(JSON.stringify(page), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
      )
    })
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(QueryClientProvider, { client: queryClient }, children)

    const { result } = renderHook(() => useTaskReviewFindingsQuery('task-1'), { wrapper })

    await waitFor(() =>
      expect(result.current.data?.items.map((finding) => finding.id)).toEqual([
        'finding-1',
        'finding-2',
      ]),
    )
    expect(fetchMock).toHaveBeenCalledTimes(2)
    const firstUrl = fetchMock.mock.calls[0][0] as URL
    const secondUrl = fetchMock.mock.calls[1][0] as URL
    expect(firstUrl.searchParams.get('limit')).toBe('100')
    expect(firstUrl.searchParams.get('cursor')).toBeNull()
    expect(secondUrl.searchParams.get('cursor')).toBe('cursor-1')
    queryClient.clear()
  })

  it('isolates open findings from history and keeps the open filter on subsequent pages', async () => {
    const pages = [
      { items: [{ id: 'wait' }], total_findings: 218, next_cursor: 'after' },
      { items: [{ id: 'held' }], total_findings: 218, next_cursor: null },
    ]
    const fetchMock = vi
      .spyOn(window, 'fetch')
      .mockImplementation(async () => new Response(JSON.stringify(pages.shift())))
    const client = new QueryClient()
    const history = { items: [{ id: 'closed' }], next_cursor: null }
    client.setQueryData(qk.reviewFindings('task-1'), history)
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(QueryClientProvider, { client }, children)
    const { result } = renderHook(() => useTaskReviewFindingsQuery('task-1', 'open'), { wrapper })
    await waitFor(() => expect(result.current.data?.total_findings).toBe(218))
    expect(result.current.data?.items.map((f) => f.id)).toEqual(['wait', 'held'])
    expect(fetchMock.mock.calls.map(([url]) => (url as URL).searchParams.get('open'))).toEqual([
      'true',
      'true',
    ])
    expect(client.getQueryData(qk.reviewFindings('task-1'))).toEqual(history)
    client.clear()
  })

  it('does not silently publish a partial open list or retry a repeating cursor', async () => {
    const fetchMock = vi
      .spyOn(window, 'fetch')
      .mockImplementation(
        async () => new Response(JSON.stringify({ items: [{ id: 'one' }], next_cursor: 'again' })),
      )
    const client = new QueryClient()
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(QueryClientProvider, { client }, children)
    const { result } = renderHook(() => useTaskReviewFindingsQuery('task-1', 'open'), { wrapper })
    await waitFor(() => expect(result.current.isError).toBe(true))
    expect(result.current.data).toBeUndefined()
    expect(fetchMock).toHaveBeenCalledTimes(2)
    client.clear()
  })

  it('cancels a paginated ledger read when the last viewer leaves', async () => {
    let finish!: (response: Response) => void
    const fetchMock = vi.spyOn(window, 'fetch').mockImplementation(
      () =>
        new Promise<Response>((resolve) => {
          finish = resolve
        }),
    )
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(QueryClientProvider, { client: queryClient }, children)
    const { unmount } = renderHook(() => useTaskReviewFindingsQuery('task-1'), { wrapper })
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    const signal = fetchMock.mock.calls[0][1]?.signal
    expect(signal?.aborted).toBe(false)
    unmount()
    expect(signal?.aborted).toBe(true)
    finish(new Response(JSON.stringify({ items: [], next_cursor: 'cursor-2' })))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(fetchMock).toHaveBeenCalledTimes(1)
    queryClient.clear()
  })

  it('invalidates Task dispatch preflight after a lifecycle transition', async () => {
    const fetchMock = vi.spyOn(window, 'fetch').mockResolvedValue(
      new Response(
        JSON.stringify({
          task_id: 'task-1',
          lifecycle: {},
          transition_id: 'transition-1',
          gate_evaluation_id: null,
          replayed: false,
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ),
    )
    const queryClient = new QueryClient()
    const invalidate = vi.spyOn(queryClient, 'invalidateQueries').mockResolvedValue()
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(QueryClientProvider, { client: queryClient }, children)

    const { result } = renderHook(() => useTransitionTaskLifecycle(), { wrapper })
    await act(async () => {
      await result.current.mutateAsync({
        taskId: 'task-1',
        toState: 'ready',
        expectedLifecycleVersion: 4,
        idempotencyKey: 'transition-key',
      })
    })

    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(invalidate).toHaveBeenCalledWith({ queryKey: qk.taskDispatch('task-1') })
    queryClient.clear()
  })
})
