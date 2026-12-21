import { describe, expect, it } from 'vitest'
import { ApiError } from './client'
import { retryQuery } from './query-retry'

describe('query retries', () => {
  it.each([401, 403])('does not retry HTTP %s', (status) =>
    expect(retryQuery(0, new ApiError('Rejected', status))).toBe(false),
  )
  it('retries transport failures once', () => {
    expect(retryQuery(0, new Error('offline'))).toBe(true)
    expect(retryQuery(1, new Error('offline'))).toBe(false)
  })
})
