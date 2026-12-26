import { readFileSync } from 'node:fs'
import { expect, test } from 'vitest'
import { ApiError, canRepeat, canRetry, explain, readProblem } from '../src/lib/problems.ts'

const api = readFileSync(new URL('../../docs/api.md', import.meta.url), 'utf8')
const problem = (code: string, more = {}) => new ApiError({ status: 400, code, detail: 'Text of the API', ...more })

test('every code of docs/api.md has a sentence and a next step', () => {
  const rows = [...api.matchAll(/^\| (4\d\d|5\d\d) \| (.*) \|$/gm)].map((m) => m[2]!)
  const codes = rows.flatMap((row) => [...row.matchAll(/`([a-z]+(?:-[a-z]+)*)`/g)].map((m) => m[1]!)).filter((c) => c !== 'diagnostics')
  expect(codes.length).toBeGreaterThan(25)
  for (const code of codes) {
    const { what, next } = explain(problem(code))
    expect(what, code).toMatch(/\.$/)
    expect(what, code).not.toBe('Text of the API')
    expect(next, code).toMatch(/\.$/)
  }
})

test('every cause of execution-failed has a sentence', () => {
  const table = api.slice(api.indexOf('| `cause` |'), api.indexOf('New codes, causes'))
  const causes = [...table.matchAll(/^\| `([a-z-]+)` \| /gm)].map((m) => m[1]!).filter((c) => c !== 'cause')
  expect(causes.length).toBeGreaterThan(8)
  const general = explain(problem('execution-failed')).what
  for (const cause of causes) expect(explain(problem('execution-failed', { cause })).what, cause).not.toBe(general)
})

test('an unknown code shows the text of the API', () => {
  expect(explain(problem('brand-new')).what).toBe('Text of the API')
  expect(explain(problem('constructor')).what).toBe('Text of the API')
  expect(explain(new Error('boom')).next).toMatch(/\.$/)
})

test('reads problems, and answers that are none', () => {
  const known = readProblem(503, '7', '{"code":"busy","detail":"d","title":"t","status":503,"new":1}')
  expect([known.code, known.retryAfter, known.detail]).toEqual(['busy', 7, 'd'])
  for (const body of ['', '<html>', '[]', 'null', '{"code":5}']) {
    expect(readProblem(502, null, body).code, body).toBe('unexpected-answer')
  }
  expect(readProblem(422, null, '{"code":"invalid-model","diagnostics":"no"}').diagnostics).toEqual([])
})

test('only what has changed nothing is tried again', () => {
  expect(['busy', 'shutting-down', 'database-unavailable', 'node-cannot-run', 'unknown-result', 'no-such-task', 'internal-error'].map((c) => canRetry(problem(c))))
    .toEqual([true, true, true, false, false, false, false])
})

test('"Try again" is only there if the same request can have another answer', () => {
  expect([400, 404, 422, 408, 500, 503, 0].map((status) => canRepeat(problem('x', { status })))).toEqual([false, false, false, true, true, true, true])
})
