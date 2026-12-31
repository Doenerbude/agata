// The errors of the API in plain words: what happened, then what to do next (docs/04-design-system.md, "Writing").
import type { ModelDiagnostic } from './api-types.ts'

interface Fields {
  status: number
  code: string
  detail: string
  cause?: string
  elementId?: string
  diagnostics?: ModelDiagnostic[]
  /** Seconds, from `Retry-After`. */
  retryAfter?: number
}

export class ApiError extends Error {
  readonly status: number
  readonly code: string
  readonly detail: string
  readonly cause: string | undefined
  readonly elementId: string | undefined
  readonly diagnostics: ModelDiagnostic[]
  readonly retryAfter: number | undefined

  constructor(fields: Fields) {
    super(fields.detail)
    this.status = fields.status
    this.code = fields.code
    this.detail = fields.detail
    this.cause = fields.cause
    this.elementId = fields.elementId
    this.diagnostics = fields.diagnostics ?? []
    this.retryAfter = fields.retryAfter
  }
}

const text = (value: unknown) => (typeof value === 'string' ? value : undefined)

/** Reads an error answer. A proxy in between can answer with anything. */
export function readProblem(status: number, retryAfter: string | null, body: string): ApiError {
  let json: Record<string, unknown> = {}
  try {
    json = Object(JSON.parse(body)) as Record<string, unknown>
  } catch { /* no JSON: `code` is missing below */ }
  const code = text(json.code)
  if (code === undefined) return new ApiError({ status, code: 'unexpected-answer', detail: `Status ${status}` })
  const seconds = Number(retryAfter ?? Number.NaN)
  return new ApiError({
    status,
    code,
    detail: text(json.detail) ?? `Status ${status}`,
    cause: text(json.cause),
    elementId: text(json.elementId),
    diagnostics: Array.isArray(json.diagnostics) ? (json.diagnostics as ModelDiagnostic[]) : [],
    retryAfter: Number.isFinite(seconds) ? seconds : undefined,
  })
}

const reload = 'Reload the page. If it happens again, the UI and the server may have different versions.'
const again = 'Nothing has changed. Try again in a few seconds.'
const list = 'Go back to the list to see what is there now.'

const problems = new Map<string, [what: string, next: string]>([
  ['malformed-request', ['The server could not read the request.', 'Check the address of the page, or what you have entered.']],
  ['invalid-cursor', ['The next page of this list is not available any more.', 'Start again at the first page.']],
  ['filters-not-supported', ['These filters do not work together.', 'Remove one of them.']],
  ['invalid-variable', ['A variable cannot be used as it is.', 'Check its name, type and value, then try again.']],
  ['invalid-business-key', ['This business key cannot be used.', 'Use a shorter one without special characters, or leave it empty.']],
  ['invalid-message-name', ['This name of a message cannot be used.', 'Use the name from the model.']],
  ['invalid-deployment', ['These files cannot be deployed together.', 'Check their names and their number, then deploy again.']],
  ['idempotency-key-not-supported', ['This request cannot have an idempotency key.', 'Remove the header, if a proxy adds it.']],
  ['invalid-idempotency-key', ['The idempotency key of this request cannot be used.', 'Remove the header, if a proxy adds it.']],
  ['idempotency-key-reused', ['The idempotency key was already used for another request, so nothing has changed.', 'Try again with a new key.']],
  ['host-not-allowed', ['The server does not accept this address.', 'Open it by its own address, or add this name to `allowed_hosts` in its settings.']],
  ['origin-not-allowed', ['The server does not accept requests from this website.', 'Add its address to `allowed_origins` in the settings of the server.']],
  ['no-such-definition', ['This version of the process does not exist.', list]],
  ['no-such-instance', ['This process instance does not exist.', list]],
  ['no-such-task', ['This task is not open any more. Somebody has completed it, or its process was canceled.', list]],
  ['no-such-job', ['This job does not exist any more. It has run, or its process was canceled or replaced by a later version.', 'Refresh the page to see how the process went on.']],
  ['no-receiver', ['Nothing waits for this message.', 'Check its name and to whom it goes, or send it again later.']],
  ['no-such-route', ['The server does not know this request.', reload]],
  ['method-not-allowed', ['The server does not know this request.', reload]],
  ['request-timeout', ['The data came too slowly.', 'Check your connection, then try again.']],
  ['task-not-locked', ['Another worker has this task, or nobody.', 'Refresh the page to see its state.']],
  ['lock-expired', ['The time of the worker for this task is over.', 'Refresh the page to see its state.']],
  ['several-receivers', ['More than one waits for this message, so nobody has received it.', 'Name the process instance or its business key.']],
  ['request-too-large', ['This is more data than the server accepts.', 'Send fewer or smaller files or variables.']],
  ['too-many-candidates', ['Too many wait for this message to find the right one.', 'Name the process instance or its business key.']],
  ['not-json', ['The server could not read the request.', reload]],
  ['invalid-model', ['The models have errors, so nothing was deployed.', 'Fix the errors below, then deploy the files again.']],
  ['execution-failed', ['The process could not go on, so nothing has changed.', 'Check the variables and the model, then try again.']],
  ['instance-too-large', ['This process instance has too much data, so nothing has changed.', 'Use fewer or smaller variables.']],
  ['internal-error', ['The server had an unexpected error.', 'Look into the log of the server, then try again.']],
  ['busy', ['The server has too much to do right now.', again]],
  ['shutting-down', ['The server is stopping.', 'Nothing has changed. Try again when it is back.']],
  ['database-unavailable', ['The server cannot reach its database.', 'Nothing has changed. Check that PostgreSQL is running, then try again.']],
  ['node-cannot-run', ['This server cannot use this process. A newer version of Agata may have stored it.', 'Nothing has changed. Update this server, or use a newer one.']],
  ['too-many-long-polls', ['Too many workers wait for tasks.', again]],
  ['unknown-result', ['The server does not know whether the change was saved.', 'Refresh the page and look before you repeat it.']],
  ['unreachable', ['The server did not answer.', 'Check that it is running and that you are connected, then try again.']],
  ['unexpected-answer', ['The answer did not come from Agata, or it is damaged.', 'Check the proxy in front of the server, then try again.']],
])

const causes = new Map<string, [what: string, next: string]>([
  ['condition', ['The condition of a sequence flow gave neither true nor false.', 'Check the variables that it uses.']],
  ['no-matching-flow', ['No condition of a gateway was true, and it has no default flow.', 'Check the variables, or add a default flow to the model.']],
  ['mapping', ['An input or output parameter could not be set.', 'Check the variables that it uses.']],
  ['task-field', ['A field of a task, such as its assignee or due date, cannot be used.', 'Check the variables that it uses.']],
  ['variable', ['A variable cannot be stored.', 'Check its name and value.']],
  ['too-many-variables', ['All variables of the process instance together are too large.', 'Use fewer or smaller variables.']],
  ['too-many-waiting', ['Too many elements of the process would wait at once.', 'Change the model so that fewer paths run at the same time.']],
  ['too-many-elements', ['Too many elements ran without a pause.', 'Look for a loop in the model that never ends.']],
  ['too-much-written', ['The process would write too much data at once.', 'Use smaller variables, or add an async boundary to the model.']],
  ['not-supported', ['This version of Agata cannot run a part of the model.', 'Change the model, or wait for a version that can.']],
])

export interface Explanation {
  what: string
  next: string
  /** The text of the API, if it says more than `what`. */
  detail?: string
}

export function explain(error: unknown): Explanation {
  if (!(error instanceof ApiError)) return { what: 'The page had an unexpected error.', next: 'Reload the page.' }
  const cause = error.code === 'execution-failed' && error.cause !== undefined ? causes.get(error.cause) : undefined
  if (cause) return { what: cause[0], next: `Nothing has changed. ${cause[1]}`, detail: error.detail }
  const known = problems.get(error.code)
  if (!known) return { what: error.detail, next: 'Check what you have entered, or try again later.' }
  return { what: known[0], next: known[1], detail: error.detail }
}

/** Whether a person can get another answer to the same request. */
export const canRepeat = (error: unknown) =>
  !(error instanceof ApiError) || error.status < 400 || error.status >= 500 || error.status === 408

/** Whether the same request can work a little later and has surely changed nothing. */
export const canRetry = (error: unknown) =>
  error instanceof ApiError && ['busy', 'shutting-down', 'database-unavailable'].includes(error.code)
