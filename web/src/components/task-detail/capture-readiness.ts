import { apiFetch } from '@/api/client'
import type { CapturePreflightResponse } from '@/types/generated'

export function checkCaptureReadiness(taskId: string, decisionId: string) {
  return apiFetch<CapturePreflightResponse>(
    `/tasks/${taskId}/human-decisions/${decisionId}/capture-preflight`,
    { method: 'POST' },
  )
}

export function captureLabel(status?: string) {
  switch (status) {
    case 'not_configured':
      return 'captureNotConfigured'
    case 'access_missing':
      return 'captureAccessMissing'
    case 'fixture_missing':
      return 'captureFixtureMissing'
    case 'both_missing':
      return 'captureBothMissing'
    case 'unavailable':
      return 'captureUnavailable'
    case 'changed':
      return 'captureChanged'
    case 'not_issued':
      return 'captureNotIssued'
    case 'pending':
      return 'capturePending'
    case 'collecting':
      return 'captureCollecting'
    case 'collected':
      return 'captureCollected'
    case 'declined':
      return 'captureDeclined'
    case 'uncertain':
      return 'captureUncertain'
    case 'fixed':
      return 'captureFixed'
    case 'closed':
      return 'captureClosed'
    case 'ready':
      return 'captureReady'
    default:
      return 'captureUnverified'
  }
}
