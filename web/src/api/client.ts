import type {
  Agent,
  BranchListResponse,
  FsListResponse,
  NotificationResponse,
  OperationsRefreshResponse,
  OperatorStatusResponse,
  PaginatedResponse,
  ProjectMemberResponse,
  ProjectTaskRoleDefaultsResponse,
  UpdateProfileRequest,
  UpdateProjectTaskRoleDefaultsRequest,
  UserResponse,
  UserSearchResult,
  ReorderSubtasksRequest,
  SettingsResponse,
  Task,
  TokenResponse,
  UnreadCountResponse,
  UpdateSettingsRequest,
  ConnectScmCredentialRequest,
  ProviderEntriesResponse,
  ProviderEntryResponse,
} from '@/types/generated'
import type { ProjectHookRunsResponse } from '@/types/generated/bindings/ProjectHookRunsResponse'
import { refreshAccess, useAuthStore } from '@/stores/auth'

const API_BASE = '/api/v1'

type ApiFetchInit = RequestInit & {
  search?: Record<string, string | number | boolean | undefined>
}

export class ApiError extends Error {
  status: number
  requestId?: string

  constructor(message: string, status: number, requestId?: string) {
    super(message)
    this.name = 'ApiError'
    this.status = status
    this.requestId = requestId
  }
}

async function apiResponse(path: string, init?: ApiFetchInit): Promise<Response> {
  const url = new URL(`${API_BASE}${path}`, window.location.origin)
  const { search, headers, ...fetchInit } = init ?? {}
  if (search) {
    for (const [key, value] of Object.entries(search)) {
      if (value !== undefined && value !== '') {
        url.searchParams.set(key, String(value))
      }
    }
  }

  const makeHeaders = (overrideToken?: string) => {
    const h = new Headers(headers)
    const isFormDataBody = typeof FormData !== 'undefined' && fetchInit.body instanceof FormData
    const hasJsonBody =
      fetchInit.body !== undefined &&
      fetchInit.body !== null &&
      fetchInit.body !== '' &&
      !isFormDataBody
    // Only advertise JSON when a body is present. Axum's Json extractor
    // treats `Content-Type: application/json` + empty body as a parse error.
    if (!h.has('content-type') && hasJsonBody) {
      h.set('content-type', 'application/json')
    }
    const token = overrideToken ?? useAuthStore.getState().accessToken
    if (token && !h.has('authorization')) {
      h.set('authorization', `Bearer ${token}`)
    }
    return h
  }

  const original = useAuthStore.getState()
  const sessionEpoch = original.sessionEpoch
  let sentToken = original.accessToken
  const explicitAuthorization = new Headers(headers).has('authorization')
  const requireSameSession = () => {
    if (useAuthStore.getState().sessionEpoch !== sessionEpoch) {
      throw new ApiError('Authentication session changed', 401)
    }
  }
  // Fan-out on a Task page must share the refresh before sending a known
  // expired credential. Older sessions without timing still use 401 recovery.
  const expiring =
    !explicitAuthorization &&
    original.accessToken &&
    original.refreshToken &&
    original.accessExpiresAt != null &&
    original.accessExpiresAt <= Date.now() + 10_000 &&
    !path.startsWith('/auth/')
  if (expiring) {
    sentToken = await refreshAccess()
    requireSameSession()
  }
  let response = await fetch(url, { ...fetchInit, headers: makeHeaders() })
  requireSameSession()

  if (response.status === 401 && !explicitAuthorization) {
    if (expiring && useAuthStore.getState().accessToken === sentToken) {
      useAuthStore.getState().clearAuth()
      throw new ApiError('Unauthorized', 401)
    }
    let newToken: string
    try {
      // A slow 401 may belong to a token another request already replaced.
      // Reuse that token rather than rotating credentials and SSE again.
      const currentToken = useAuthStore.getState().accessToken
      newToken = currentToken && currentToken !== sentToken ? currentToken : await refreshAccess()
    } catch {
      if (useAuthStore.getState().sessionEpoch === sessionEpoch) useAuthStore.getState().clearAuth()
      throw new ApiError('Unauthorized', 401)
    }
    requireSameSession()
    response = await fetch(url, { ...fetchInit, headers: makeHeaders(newToken) })
    requireSameSession()
    if (response.status === 401 && useAuthStore.getState().accessToken === newToken) {
      useAuthStore.getState().clearAuth()
      throw new ApiError('Unauthorized', 401)
    }
  }

  if (!response.ok) {
    const text = await response.text()
    throw new ApiError(
      text || response.statusText,
      response.status,
      response.headers.get('x-request-id') ?? undefined,
    )
  }

  return response
}

export async function apiFetch<T>(path: string, init?: ApiFetchInit): Promise<T> {
  const sessionEpoch = useAuthStore.getState().sessionEpoch
  const response = await apiResponse(path, init)
  const text = await response.text()
  if (useAuthStore.getState().sessionEpoch !== sessionEpoch)
    throw new ApiError('Authentication session changed', 401)
  if (response.status === 204 || text.length === 0) {
    return undefined as T
  }

  return JSON.parse(text) as T
}

export async function apiFetchBlob(path: string, init?: ApiFetchInit): Promise<Blob> {
  const sessionEpoch = useAuthStore.getState().sessionEpoch
  const response = await apiResponse(path, init)
  const blob = await response.blob()
  if (useAuthStore.getState().sessionEpoch !== sessionEpoch)
    throw new ApiError('Authentication session changed', 401)
  return blob
}

export function listFsEntries(path: string, daemonId: string): Promise<FsListResponse> {
  return apiFetch<FsListResponse>('/fs/list', {
    search: { path, daemon_id: daemonId },
  })
}

export function listBranches(path: string, daemonId: string): Promise<BranchListResponse> {
  return apiFetch<BranchListResponse>('/fs/branches', {
    search: { path, daemon_id: daemonId },
  })
}

export function listScmCredentials(): Promise<ProviderEntriesResponse> {
  return apiFetch<ProviderEntriesResponse>('/providers', { search: { purpose: 'scm' } })
}

export function connectScmCredential(
  request: ConnectScmCredentialRequest,
): Promise<ProviderEntryResponse> {
  return apiFetch<ProviderEntryResponse>('/providers', {
    method: 'POST',
    body: JSON.stringify(request),
  })
}

export function listAgents(limit = 100, cursor?: string): Promise<PaginatedResponse<Agent>> {
  return apiFetch<PaginatedResponse<Agent>>('/agents', {
    search: { limit, cursor },
  })
}

export async function reorderSubtasks(taskId: string, body: ReorderSubtasksRequest): Promise<Task> {
  return apiFetch<Task>(`/tasks/${taskId}/subtasks/reorder`, {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export interface TaskDependency {
  task_id: string
  depends_on_id: string
  created_at: string
}

export function listDependencies(taskId: string): Promise<TaskDependency[]> {
  return apiFetch<TaskDependency[]>(`/tasks/${taskId}/dependencies`)
}

export function listDependents(taskId: string): Promise<TaskDependency[]> {
  return apiFetch<TaskDependency[]>(`/tasks/${taskId}/dependents`)
}

export function addDependency(
  taskId: string,
  dependsOnId: string,
  expectedGraphVersion: number,
  idempotencyKey: string,
): Promise<void> {
  return apiFetch<void>(`/tasks/${encodeURIComponent(taskId)}/dependencies`, {
    method: 'POST',
    body: JSON.stringify({
      depends_on_id: dependsOnId,
      expected_graph_version: expectedGraphVersion,
      idempotency_key: idempotencyKey,
    }),
  })
}

export function removeDependency(
  taskId: string,
  dependsOnId: string,
  expectedGraphVersion: number,
  idempotencyKey: string,
): Promise<void> {
  return apiFetch<void>(
    `/tasks/${encodeURIComponent(taskId)}/dependencies/${encodeURIComponent(dependsOnId)}`,
    {
      method: 'DELETE',
      body: JSON.stringify({
        expected_graph_version: expectedGraphVersion,
        idempotency_key: idempotencyKey,
      }),
    },
  )
}

export function listNotifications(params?: {
  project_id?: string
  read?: boolean
  cursor?: string
  limit?: number
}): Promise<PaginatedResponse<NotificationResponse>> {
  return apiFetch<PaginatedResponse<NotificationResponse>>('/notifications', {
    search: params,
  })
}

export function getUnreadNotificationCount(projectId?: string): Promise<UnreadCountResponse> {
  return apiFetch<UnreadCountResponse>('/notifications/unread-count', {
    search: { project_id: projectId },
  })
}

export function getOperationsStatus(): Promise<OperatorStatusResponse> {
  return apiFetch<OperatorStatusResponse>('/operations/status')
}

export function refreshOperations(): Promise<OperationsRefreshResponse> {
  return apiFetch<OperationsRefreshResponse>('/operations/refresh', { method: 'POST' })
}

export function listProjectHookRuns(
  projectId: string,
  cursor?: string,
  limit = 20,
): Promise<ProjectHookRunsResponse> {
  return apiFetch<ProjectHookRunsResponse>(`/projects/${projectId}/project_hook_runs`, {
    search: { cursor, limit },
  })
}

export function markNotificationRead(notificationId: string): Promise<NotificationResponse> {
  return apiFetch<NotificationResponse>(`/notifications/${notificationId}/read`, {
    method: 'PATCH',
  })
}

export function markAllNotificationsRead(projectId?: string): Promise<void> {
  return apiFetch<void>('/notifications/mark-all-read', {
    method: 'POST',
    search: { project_id: projectId },
  })
}

export function deleteNotification(notificationId: string): Promise<void> {
  return apiFetch<void>(`/notifications/${notificationId}`, {
    method: 'DELETE',
  })
}

export function getSettings(): Promise<SettingsResponse> {
  return apiFetch<SettingsResponse>('/settings')
}

export function updateSettings(body: UpdateSettingsRequest): Promise<SettingsResponse> {
  return apiFetch<SettingsResponse>('/settings', {
    method: 'PUT',
    body: JSON.stringify(body),
  })
}

// --- User Profile ---

export function updateMe(body: UpdateProfileRequest): Promise<UserResponse> {
  return apiFetch<UserResponse>('/auth/me', {
    method: 'PATCH',
    body: JSON.stringify(body),
  })
}

// --- Personal Access Tokens ---

export function listPats(): Promise<TokenResponse[]> {
  return apiFetch<TokenResponse[]>('/auth/tokens')
}

export function createPat(body: {
  name: string
  expires_at?: string | null
}): Promise<TokenResponse> {
  return apiFetch<TokenResponse>('/auth/tokens', {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function deletePat(id: string): Promise<void> {
  return apiFetch<void>(`/auth/tokens/${id}`, { method: 'DELETE' })
}

// --- User Search ---

export function searchUsers(q: string): Promise<UserSearchResult[]> {
  return apiFetch<UserSearchResult[]>('/users/search', { search: { q, limit: 10 } })
}

// --- Project Members ---

export function listMembers(projectId: string): Promise<ProjectMemberResponse[]> {
  return apiFetch<ProjectMemberResponse[]>(`/projects/${projectId}/members`)
}

export function getProjectTaskRoleDefaults(
  projectId: string,
): Promise<ProjectTaskRoleDefaultsResponse> {
  return apiFetch<ProjectTaskRoleDefaultsResponse>(`/projects/${projectId}/task-role-defaults`)
}

export function updateProjectTaskRoleDefaults(
  projectId: string,
  body: UpdateProjectTaskRoleDefaultsRequest,
): Promise<ProjectTaskRoleDefaultsResponse> {
  return apiFetch<ProjectTaskRoleDefaultsResponse>(`/projects/${projectId}/task-role-defaults`, {
    method: 'PUT',
    body: JSON.stringify(body),
  })
}

export function addMember(
  projectId: string,
  body: { user_id: string; role: string },
): Promise<ProjectMemberResponse> {
  return apiFetch<ProjectMemberResponse>(`/projects/${projectId}/members`, {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function updateMemberRole(
  projectId: string,
  userId: string,
  body: { role: string },
): Promise<ProjectMemberResponse> {
  return apiFetch<ProjectMemberResponse>(`/projects/${projectId}/members/${userId}`, {
    method: 'PATCH',
    body: JSON.stringify(body),
  })
}

export function removeMember(projectId: string, userId: string): Promise<void> {
  return apiFetch<void>(`/projects/${projectId}/members/${userId}`, { method: 'DELETE' })
}
