// Filters in the URL, so that links and the back button work. They are texts: an ID such as 0123 stays as it is.

export function parseSearch(search: string): Record<string, string> {
  const result: Record<string, string> = {}
  for (const [name, value] of new URLSearchParams(search)) {
    if (!Object.hasOwn(result, name)) result[name] = value
  }
  return result
}

export function stringifySearch(search: Record<string, unknown>): string {
  const query = new URLSearchParams()
  for (const [name, value] of Object.entries(search)) {
    if (value !== undefined && value !== '') query.set(name, String(value))
  }
  const text = query.toString()
  return text === '' ? '' : `?${text}`
}

const shows = {
  active: ['state', 'active'],
  completed: ['state', 'completed'],
  canceled: ['state', 'terminated'],
  failed: ['failed', 'true'],
  stuck: ['stuck', 'true'],
} as const

export type Show = keyof typeof shows

export interface InstanceSearch {
  show?: Show
  /** The ID of a definition: one version of a process. */
  definition?: string
  /** The key of a process: all its versions. */
  process?: string
  businessKey?: string
}

const UUID = /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i
const text = (value: unknown) => (typeof value === 'string' && value !== '' ? value : undefined)
const uuid = (value: unknown) => (typeof value === 'string' && UUID.test(value) ? value : undefined)

/** `failed` and `stuck` work only alone (docs/api.md, "Lists"). */
export const standsAlone = (show: Show | undefined) => show === 'failed' || show === 'stuck'

/** Keeps only filters that the API knows and that go together. */
export function instanceSearch(raw: Record<string, unknown>): InstanceSearch {
  const show = typeof raw.show === 'string' && Object.hasOwn(shows, raw.show) ? (raw.show as Show) : undefined
  const result: InstanceSearch = show ? { show } : {}
  if (standsAlone(show)) return result
  const definition = uuid(raw.definition)
  const process = text(raw.process)
  const businessKey = text(raw.businessKey)
  if (definition) return { ...result, definition }
  if (process) return { ...result, process }
  if (businessKey) return { ...result, businessKey }
  return result
}

/** The state on the page of one version. The API has no failed or stuck instances of a version alone. */
export function processSearch(raw: Record<string, unknown>): Pick<InstanceSearch, 'show'> {
  const { show } = instanceSearch({ show: raw.show })
  return show && !standsAlone(show) ? { show } : {}
}

export function instanceQuery(search: InstanceSearch): URLSearchParams {
  const query = new URLSearchParams()
  if (search.show) query.set(shows[search.show][0], shows[search.show][1])
  if (search.definition) query.set('definitionId', search.definition)
  if (search.process) query.set('definitionKey', search.process)
  if (search.businessKey) query.set('businessKey', search.businessKey)
  return query
}

export interface TaskSearch {
  instance?: string
  assignee?: string
  unassigned?: 'true'
}

export function taskSearch(raw: Record<string, unknown>): TaskSearch {
  const instance = uuid(raw.instance)
  const assignee = text(raw.assignee)
  if (instance) return { instance }
  if (assignee) return { assignee }
  return raw.unassigned === 'true' ? { unassigned: 'true' } : {}
}

export function taskQuery(search: TaskSearch): URLSearchParams {
  const query = new URLSearchParams()
  if (search.instance) query.set('processInstanceId', search.instance)
  if (search.assignee) query.set('assignee', search.assignee)
  if (search.unassigned) query.set('unassigned', 'true')
  return query
}
