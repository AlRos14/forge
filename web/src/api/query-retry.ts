import { ApiError } from './client'

/** Authentication/authority failures are terminal; transport errors get one retry. */
export function retryQuery(failureCount: number, error: unknown): boolean {
  return !(error instanceof ApiError && [401, 403].includes(error.status)) && failureCount < 1
}
