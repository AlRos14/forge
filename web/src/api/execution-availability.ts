import { useQuery } from '@tanstack/react-query'

import { apiFetch } from '@/api/client'
import type { ExecutionAvailabilityRetryResponse } from '@/types/generated/bindings/ExecutionAvailabilityRetryResponse'

export function useExecutionAvailabilityRetry(executionId: string, enabled = true) {
  return useQuery({
    queryKey: ['executionAvailabilityRetry', executionId],
    queryFn: () => apiFetch<ExecutionAvailabilityRetryResponse>(
      `/executions/${executionId}/availability-retry`,
    ),
    enabled,
    refetchInterval: 10_000,
  })
}
