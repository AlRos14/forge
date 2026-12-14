import { afterEach, describe, expect, it, vi } from 'vitest'

import { addDependency, apiFetch, removeDependency } from './client'
import { useAuthStore } from '@/stores/auth'
import type { UserResponse } from '@/types/generated'

describe('apiFetch', () => {
  afterEach(() => {
    vi.restoreAllMocks()
    useAuthStore.getState().clearAuth()
  })

  it('returns undefined for successful empty responses', async () => {
    vi.spyOn(window, 'fetch').mockResolvedValue(
      new Response(null, {
        status: 201,
        statusText: 'Created',
      }),
    )

    await expect(
      apiFetch<void>('/tasks/task-id/dependencies', { method: 'POST' }),
    ).resolves.toBeUndefined()
  })

  it('does not send application/json when the request has no body', async () => {
    const fetchMock = vi.spyOn(window, 'fetch').mockResolvedValue(
      new Response(null, {
        status: 204,
        statusText: 'No Content',
      }),
    )

    await apiFetch<void>('/tasks/task-id/cancel', { method: 'POST' })

    const init = fetchMock.mock.calls[0]?.[1] as RequestInit
    const headers = new Headers(init.headers)
    expect(headers.get('content-type')).toBeNull()
  })

  it('sets application/json when sending a JSON body', async () => {
    const fetchMock = vi.spyOn(window, 'fetch').mockResolvedValue(
      new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    )

    await apiFetch<{ ok: boolean }>('/tasks/task-id/cancel', {
      method: 'POST',
      body: JSON.stringify({}),
    })

    const init = fetchMock.mock.calls[0]?.[1] as RequestInit
    const headers = new Headers(init.headers)
    expect(headers.get('content-type')).toBe('application/json')
  })

  it('parses successful JSON responses', async () => {
    vi.spyOn(window, 'fetch').mockResolvedValue(
      new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    )

    await expect(apiFetch<{ ok: boolean }>('/status')).resolves.toEqual({ ok: true })
  })

  it('fences Task dependency writes with the current Project graph version and replay key', async () => {
    const fetchMock = vi
      .spyOn(window, 'fetch')
      .mockResolvedValue(new Response(null, { status: 204, statusText: 'No Content' }))

    await addDependency('task id', 'prerequisite id', 4, 'add-key')
    await removeDependency('task id', 'prerequisite id', 5, 'remove-key')

    const addCall = fetchMock.mock.calls[0]
    expect(String(addCall?.[0])).toContain('/tasks/task%20id/dependencies')
    expect(JSON.parse((addCall?.[1] as RequestInit).body as string)).toEqual({
      depends_on_id: 'prerequisite id',
      expected_graph_version: 4,
      idempotency_key: 'add-key',
    })
    const removeCall = fetchMock.mock.calls[1]
    expect((removeCall?.[1] as RequestInit).method).toBe('DELETE')
    expect(String(removeCall?.[0])).toContain('/tasks/task%20id/dependencies/prerequisite%20id')
    expect(JSON.parse((removeCall?.[1] as RequestInit).body as string)).toEqual({
      expected_graph_version: 5,
      idempotency_key: 'remove-key',
    })
  })
})

const credentials = (access: string, refresh = 'refresh-initial') => ({
  access_token: access,
  refresh_token: refresh,
  token_type: 'Bearer',
  expires_in: 3600,
})
const user = { id: 'user-a' } as UserResponse
function login() {
  useAuthStore.getState().setAuth(credentials('expired'), user)
}
function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

describe('API authentication recovery', () => {
  afterEach(() => {
    vi.restoreAllMocks()
    useAuthStore.getState().clearAuth()
  })
  it('rotates a known expiring token once before parallel Task requests', async () => {
    useAuthStore.getState().setAuth({ ...credentials('expired'), expires_in: 1 }, user)
    const fetch = vi.spyOn(window, 'fetch').mockImplementation(async (input, init) => {
      if (String(input).endsWith('/auth/refresh'))
        return new Response(JSON.stringify(credentials('current')))
      expect(new Headers(init?.headers).get('authorization')).toBe('Bearer current')
      return new Response('{"ok":true}')
    })
    await Promise.all(Array.from({ length: 40 }, (_, i) => apiFetch(`/tasks/${i}`)))
    expect(fetch).toHaveBeenCalledTimes(41)
  })
  it('reuses the current token when an older concurrent request returns a late 401', async () => {
    login()
    const late = deferred<Response>()
    const fetch = vi.spyOn(window, 'fetch').mockImplementation(async (input, init) => {
      const path = String(input)
      if (path.endsWith('/auth/refresh'))
        return new Response(JSON.stringify(credentials('current', 'refresh-current')))
      const token = new Headers(init?.headers).get('authorization')
      if (token === 'Bearer current') return new Response('{"ok":true}')
      if (path.endsWith('/slow')) return late.promise
      return new Response(null, { status: 401 })
    })
    const slow = apiFetch('/slow')
    await apiFetch('/fast')
    late.resolve(new Response(null, { status: 401 }))
    await expect(slow).resolves.toEqual({ ok: true })
    expect(fetch.mock.calls.filter(([url]) => String(url).endsWith('/auth/refresh'))).toHaveLength(
      1,
    )
    expect(useAuthStore.getState().accessToken).toBe('current')
  })
  it('ends authentication after a fresh token is also rejected, with no third attempt', async () => {
    login()
    const fetch = vi
      .spyOn(window, 'fetch')
      .mockImplementation(async (input) =>
        String(input).endsWith('/auth/refresh')
          ? new Response(JSON.stringify(credentials('current')))
          : new Response(null, { status: 401 }),
      )
    await expect(apiFetch('/tasks')).rejects.toMatchObject({ status: 401 })
    expect(fetch).toHaveBeenCalledTimes(3)
    expect(useAuthStore.getState().accessToken).toBeNull()
  })
  it('does not replace a new login with a delayed refresh from the previous session', async () => {
    login()
    const refresh = deferred<Response>()
    const started = deferred<void>()
    const fetch = vi.spyOn(window, 'fetch').mockImplementation(async (input) => {
      if (String(input).endsWith('/auth/refresh')) {
        started.resolve()
        return refresh.promise
      }
      return new Response(null, { status: 401 })
    })
    const old = apiFetch('/tasks')
    const rejected = expect(old).rejects.toMatchObject({ status: 401 })
    await started.promise
    useAuthStore
      .getState()
      .setAuth(credentials('other-session', 'other-refresh'), { id: 'user-b' } as UserResponse)
    refresh.resolve(new Response(JSON.stringify(credentials('obsolete'))))
    await rejected
    expect(useAuthStore.getState().accessToken).toBe('other-session')
    expect(fetch).toHaveBeenCalledTimes(2)
  })
  it('does not refresh or clear browser credentials for an explicit Authorization header', async () => {
    login()
    const fetch = vi.spyOn(window, 'fetch').mockResolvedValue(new Response(null, { status: 401 }))
    await expect(
      apiFetch('/tasks', { headers: { authorization: 'Bearer explicit-credential' } }),
    ).rejects.toMatchObject({ status: 401 })
    expect(fetch).toHaveBeenCalledTimes(1)
    expect(useAuthStore.getState().accessToken).toBe('expired')
  })
  it('discards a delayed response body from the previous login', async () => {
    login()
    const body = deferred<string>()
    const started = deferred<void>()
    const response = new Response()
    vi.spyOn(response, 'text').mockImplementation(() => {
      started.resolve()
      return body.promise
    })
    vi.spyOn(window, 'fetch').mockResolvedValue(response)
    const previous = apiFetch('/slow-body')
    const rejected = expect(previous).rejects.toMatchObject({ status: 401 })
    await started.promise
    useAuthStore.getState().setAuth(credentials('other-session'), { id: 'user-b' } as UserResponse)
    body.resolve('{"private":"previous-user"}')
    await rejected
    expect(useAuthStore.getState().accessToken).toBe('other-session')
  })
})
