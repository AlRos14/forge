import { create } from 'zustand'
import { createJSONStorage, persist } from 'zustand/middleware'
import type { AuthResponse, UserResponse } from '@/types/generated'

type AuthState = {
  sessionEpoch: number
  accessToken: string | null
  accessExpiresAt: number | null
  refreshToken: string | null
  user: UserResponse | null
  setAuth: (auth: AuthResponse, user: UserResponse) => void
  updateTokens: (auth: AuthResponse) => void
  updateUser: (user: UserResponse) => void
  clearAuth: () => void
}

export const useAuthStore = create<AuthState>()(
  persist(
    (set) => ({
      sessionEpoch: 0,
      accessToken: null,
      accessExpiresAt: null,
      refreshToken: null,
      user: null,
      setAuth: (auth, user) =>
        set((state) => ({
          sessionEpoch: state.sessionEpoch + 1,
          accessToken: auth.access_token,
          accessExpiresAt: Date.now() + auth.expires_in * 1000,
          refreshToken: auth.refresh_token,
          user,
        })),
      updateTokens: (auth) =>
        set({
          accessToken: auth.access_token,
          accessExpiresAt: Date.now() + auth.expires_in * 1000,
          refreshToken: auth.refresh_token,
        }),
      updateUser: (user) => set({ user }),
      clearAuth: () =>
        set((state) => ({
          sessionEpoch: state.sessionEpoch + 1,
          accessToken: null,
          accessExpiresAt: null,
          refreshToken: null,
          user: null,
        })),
    }),
    {
      name: 'forge-auth',
      storage: createJSONStorage(() => window.localStorage),
      partialize: (state) => ({
        accessToken: state.accessToken,
        accessExpiresAt: state.accessExpiresAt,
        refreshToken: state.refreshToken,
        user: state.user,
      }),
    },
  ),
)

// Module-level singleton ensures concurrent 401s share one refresh request
let pendingRefresh: { sessionEpoch: number; promise: Promise<string> } | null = null

export async function refreshAccess(): Promise<string> {
  const { refreshToken, sessionEpoch, updateTokens, clearAuth } = useAuthStore.getState()
  if (pendingRefresh?.sessionEpoch === sessionEpoch) return pendingRefresh.promise
  if (!refreshToken) {
    clearAuth()
    throw new Error('No refresh token')
  }

  const promise = (async (): Promise<string> => {
    const response = await fetch('/api/v1/auth/refresh', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ refresh_token: refreshToken }),
    })
    if (useAuthStore.getState().sessionEpoch !== sessionEpoch)
      throw new Error('Authentication session changed')
    if (!response.ok) {
      clearAuth()
      throw new Error('Token refresh failed')
    }
    const auth = (await response.json()) as AuthResponse
    if (useAuthStore.getState().sessionEpoch !== sessionEpoch)
      throw new Error('Authentication session changed')
    updateTokens(auth)
    return auth.access_token
  })().finally(() => {
    if (pendingRefresh?.sessionEpoch === sessionEpoch) pendingRefresh = null
  })
  pendingRefresh = { sessionEpoch, promise }
  return promise
}
