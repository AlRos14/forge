import { useQuery } from '@tanstack/react-query'
import type { ReviewContextResponse, UpdateReviewContextRequest } from '@/types/generated'
import { apiFetch } from './client'

export const reviewContextKey = (taskId: string) => ['task-review-context', taskId] as const

export function useReviewContext(taskId: string, enabled = true) {
  return useQuery({
    queryKey: reviewContextKey(taskId),
    enabled,
    queryFn: ({ signal }) =>
      apiFetch<ReviewContextResponse>(`/tasks/${taskId}/review-context`, { signal }),
  })
}

export function saveReviewContext(taskId: string, input: UpdateReviewContextRequest) {
  return apiFetch<ReviewContextResponse>(`/tasks/${taskId}/review-context`, {
    method: 'PUT',
    body: JSON.stringify(input),
  })
}
