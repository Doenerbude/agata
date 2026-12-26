import { afterEach, expect, test, vi } from 'vitest'
import { putJson } from '../src/lib/api.ts'
import { isGone, parseAttempts, retryRequest, retryResult } from '../src/lib/retry.ts'
import { ApiError } from '../src/lib/problems.ts'

const answer = (status: number, body: string) => vi.stubGlobal('fetch', vi.fn(async () => new Response(body, { status })))
afterEach(() => vi.unstubAllGlobals())

test('attempts are whole numbers from 1 to 10,000', () => {
  expect(['1', ' 3 ', '10000'].map(parseAttempts)).toEqual([1, 3, 10_000])
  for (const text of ['', '0', '-1', '1.5', '1e3', '10001', '0x10', 'three', '99999999999999999999']) expect(parseAttempts(text), text).toBeUndefined()
})

test('a retry sends the attempts, and escapes the ID', () => {
  expect(retryRequest('jobs', 'a/b', 3)).toEqual(['/jobs/a%2Fb/retries', '{"retries":3}'])
  expect(retryRequest('external-tasks', '1', 1)).toEqual(['/external-tasks/1/retries', '{"retries":1}'])
})

test('the result says when it runs', () => {
  const now = Date.parse('2026-12-26T12:00:00Z')
  expect(retryResult('jobs', undefined, now)).toEqual({ now: true })
  expect(retryResult('external-tasks', null, now)).toEqual({ now: true })
  expect(retryResult('external-tasks', '2026-12-26T11:59:00Z', now)).toEqual({ now: true })
  expect(retryResult('external-tasks', '2026-12-26T12:01:00Z', now)).toEqual({ now: false, from: '2026-12-26T12:01:00Z' })
})

test('somebody else was faster: there is nothing left to try again', () => {
  const problem = (code: string) => new ApiError({ status: 404, code, detail: '' })
  expect(['no-such-job', 'no-such-task', 'busy', 'unknown-result'].map((c) => isGone(problem(c)))).toEqual([true, true, false, false])
  expect(isGone(new Error('x'))).toBe(false)
})

test('a PUT without a clear answer may have changed something', async () => {
  answer(502, '<html>')
  await expect(putJson('/x', '{}')).rejects.toMatchObject({ code: 'unknown-result' })
  answer(200, 'no json')
  await expect(putJson('/x', '{}')).rejects.toMatchObject({ code: 'unknown-result' })
  answer(404, '{"code":"no-such-job","detail":"d"}')
  await expect(putJson('/x', '{}')).rejects.toMatchObject({ code: 'no-such-job' })
  answer(200, '{"retries":3}')
  await expect(putJson('/x', '{"retries":3}')).resolves.toEqual({ retries: 3 })
  expect(vi.mocked(fetch).mock.calls[0]![1]).toMatchObject({ method: 'PUT', body: '{"retries":3}' })
})
