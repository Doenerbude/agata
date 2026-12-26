import { parseExact } from './exact-json.ts'
import { ApiError, readProblem } from './problems.ts'
import { readVariables, type VariablePage } from './variables.ts'

const base = '/api/v1'

interface Options {
  method?: 'GET' | 'POST' | 'PUT'
  /** JSON as text, so that no number is rounded on the way. */
  body?: string
  signal?: AbortSignal
}

const unknownResult = (status: number) => new ApiError({ status, code: 'unknown-result', detail: `Status ${status}` })

async function send(path: string, { method = 'GET', body, signal }: Options = {}): Promise<string> {
  const headers: Record<string, string> = { Accept: 'application/json' }
  if (body !== undefined) headers['Content-Type'] = 'application/json'
  let status: number
  let ok: boolean
  let retryAfter: string | null
  let text: string
  try {
    const response = await fetch(base + path, { method, headers, body, signal })
    ;({ status, ok } = response)
    retryAfter = response.headers.get('Retry-After')
    text = await response.text()
  } catch (error) {
    if (signal?.aborted) throw error
    // A change may have reached the server before the connection broke.
    throw method === 'GET' ? new ApiError({ status: 0, code: 'unreachable', detail: 'No answer' }) : unknownResult(0)
  }
  if (!ok) {
    const problem = readProblem(status, retryAfter, text)
    // A proxy gave up, but the server may have gone on.
    if (method !== 'GET' && status >= 500 && problem.code === 'unexpected-answer') throw unknownResult(status)
    throw problem
  }
  return text
}

function read<T>(text: string, parse: (text: string) => T): T {
  try {
    return parse(text)
  } catch {
    throw new ApiError({ status: 200, code: 'unexpected-answer', detail: 'The answer is not the expected JSON' })
  }
}

export async function getJson<T>(path: string, signal?: AbortSignal): Promise<T> {
  return read(await send(path, { signal }), (text) => JSON.parse(text) as T)
}

/** A file as text, such as a model. Nothing in it is read. */
export const getText = (path: string, signal?: AbortSignal) => send(path, { signal })

async function change<T>(method: 'POST' | 'PUT', path: string, body: string): Promise<T> {
  const text = await send(path, { method, body })
  try {
    return JSON.parse(text) as T
  } catch {
    throw unknownResult(200)
  }
}

export const postJson = <T>(path: string, body = '{}') => change<T>('POST', path, body)
export const putJson = <T>(path: string, body: string) => change<T>('PUT', path, body)

/** The path of one object. IDs come from the URL of the page, so they are escaped. */
export const pathOf = (kind: string, id: string, action = '') => `/${kind}/${encodeURIComponent(id)}${action}`

export async function getVariables(instance: string, after: string | undefined, signal: AbortSignal): Promise<VariablePage> {
  const query = new URLSearchParams({ values: 'true', limit: '50' })
  if (after !== undefined) query.set('after', after)
  const text = await send(`${pathOf('process-instances', instance, '/variables')}?${query}`, { signal })
  return read(text, (body) => readVariables(parseExact(body)))
}
