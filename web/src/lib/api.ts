import { parseExact } from './exact-json.ts'
import { ApiError, readProblem } from './problems.ts'
import { readVariables, type VariablePage } from './variables.ts'

const base = '/api/v1'

interface Options {
  method?: 'GET' | 'POST'
  /** JSON as text, so that no number is rounded on the way. */
  body?: string
  signal?: AbortSignal
}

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
    throw new ApiError({ status: 0, code: method === 'GET' ? 'unreachable' : 'unknown-result', detail: 'No answer' })
  }
  if (!ok) throw readProblem(status, retryAfter, text)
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

export async function postJson<T>(path: string, body = '{}'): Promise<T> {
  return read(await send(path, { method: 'POST', body }), (text) => JSON.parse(text) as T)
}

/** The path of one object. IDs come from the URL of the page, so they are escaped. */
export const pathOf = (kind: string, id: string, action = '') => `/${kind}/${encodeURIComponent(id)}${action}`

export async function getVariables(instance: string, after: string | undefined, signal: AbortSignal): Promise<VariablePage> {
  const query = new URLSearchParams({ values: 'true', limit: '50' })
  if (after !== undefined) query.set('after', after)
  const text = await send(`${pathOf('process-instances', instance, '/variables')}?${query}`, { signal })
  return read(text, (body) => readVariables(parseExact(body)))
}
