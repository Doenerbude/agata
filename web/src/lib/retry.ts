// "Try again" for jobs and external tasks without retries (docs/api.md, "What has failed").
import { pathOf } from './api.ts'
import { ApiError } from './problems.ts'

export type RetryKind = 'jobs' | 'external-tasks'

export const maxAttempts = 10_000

export function parseAttempts(text: string): number | undefined {
  const value = /^\d{1,5}$/.test(text.trim()) ? Number(text) : 0
  return value >= 1 && value <= maxAttempts ? value : undefined
}

export const retryRequest = (kind: RetryKind, id: string, attempts: number): [path: string, body: string] =>
  [pathOf(kind, id, '/retries'), JSON.stringify({ retries: attempts })]

/** A job runs at once. A lock or a pause of an external task goes on after the retry. */
export function retryResult(kind: RetryKind, lockExpiresAt: string | null | undefined, now = Date.now()): { now: true } | { now: false; from: string } {
  if (kind === 'external-tasks' && lockExpiresAt && Date.parse(lockExpiresAt) > now) return { now: false, from: lockExpiresAt }
  return { now: true }
}

/** Whether the job or task has ended in the meantime. */
export const isGone = (error: unknown) => error instanceof ApiError && (error.code === 'no-such-job' || error.code === 'no-such-task')
