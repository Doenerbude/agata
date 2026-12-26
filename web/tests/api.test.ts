import { afterEach, expect, test, vi } from 'vitest'
import { getJson, postJson } from '../src/lib/api.ts'
import { ApiError } from '../src/lib/problems.ts'

afterEach(() => vi.unstubAllGlobals())

async function codeOf(method: 'GET' | 'POST', answer: () => Promise<Response>): Promise<string> {
  vi.stubGlobal('fetch', answer)
  try {
    await (method === 'GET' ? getJson('/x') : postJson('/x'))
    return 'no error'
  } catch (error) {
    return error instanceof ApiError ? error.code : String(error)
  }
}
const answer = (status: number, body: string) => () => Promise.resolve(new Response(body, { status }))

test('a change whose result nobody knows is never called undone', async () => {
  for (const status of [500, 502, 504]) expect(await codeOf('POST', answer(status, '<html>')), String(status)).toBe('unknown-result')
  for (const body of ['', '{"id":', '<html>']) expect(await codeOf('POST', answer(201, body)), body).toBe('unknown-result')
  expect(await codeOf('POST', () => Promise.reject(new TypeError('connection lost')))).toBe('unknown-result')
})

test('a change that was refused, and errors of the API, keep their meaning', async () => {
  expect(await codeOf('POST', answer(413, '<html>'))).toBe('unexpected-answer')
  expect(await codeOf('POST', answer(503, '{"code":"busy"}'))).toBe('busy')
  expect(await codeOf('POST', answer(201, '{"id":"1"}'))).toBe('no error')
})

test('reading can always be tried again', async () => {
  expect(await codeOf('GET', answer(502, '<html>'))).toBe('unexpected-answer')
  expect(await codeOf('GET', answer(200, '{'))).toBe('unexpected-answer')
  expect(await codeOf('GET', () => Promise.reject(new TypeError('connection lost')))).toBe('unreachable')
})
