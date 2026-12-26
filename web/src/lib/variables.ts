// Variables as the pages show them and as forms send them. No value goes through a JavaScript number.
import { formatJson, isJsonNumber, type ExactJson } from './exact-json.ts'

export interface VariableView {
  name: string
  type: string
  /** Missing if the server left out the value. */
  text?: string
  /** Why there is no value, such as `too-large`. */
  missing?: string
  /** Decimals and dates inside of the JSON came as texts. */
  converted?: true
}

export interface VariablePage {
  items: VariableView[]
  next?: string
}

const textOf = (value: ExactJson | undefined) => (typeof value === 'string' ? value : undefined)

export function readVariables(answer: ExactJson): VariablePage {
  const variables = answer instanceof Map ? answer.get('variables') : undefined
  if (!(answer instanceof Map) || !(variables instanceof Map)) throw new Error('The answer has no variables')
  const items = [...variables].map(([name, field]): VariableView => {
    const variable = field instanceof Map ? field : new Map<string, ExactJson>()
    const type = textOf(variable.get('type')) ?? 'unknown'
    const value = variable.get('value')
    if (value === undefined) return { name, type, missing: textOf(variable.get('omitted')) ?? 'unknown' }
    const view: VariableView = { name, type, text: typeof value === 'string' && type !== 'json' ? value : formatJson(value) }
    return variable.get('converted') === true ? { ...view, converted: true } : view
  })
  return { items, next: textOf(answer.get('next')) }
}

export const kinds = {
  string: 'Text',
  number: 'Number',
  decimal: 'Exact decimal',
  bool: 'Yes or no',
  date: 'Date',
  datetime: 'Date and time',
  json: 'JSON',
  null: 'No value',
} as const

export type Kind = keyof typeof kinds

/** A variable in a form. */
export interface Draft {
  id: number
  name: string
  kind: Kind
  text: string
}

/** A form row for a variable that exists, or nothing if sending it back would change its type. */
export function draftOf(variable: VariableView, id: number): Draft | undefined {
  const kind = variable.type
  if (variable.text === undefined || variable.converted || !Object.hasOwn(kinds, kind)) return undefined
  return { id, name: variable.name, kind: kind as Kind, text: kind === 'null' ? '' : variable.text }
}

export interface DraftError {
  field: 'name' | 'text'
  message: string
}

export type Encoded = { ok: true; json: string } | { ok: false; errors: Map<number, DraftError> }

const shorten = (text: string) => (text.length > 40 ? `${text.slice(0, 40)}…` : text)

/** The JSON of one value, or what is wrong with it. */
function encodeValue({ kind, text }: Draft): { json: string } | { error: string } {
  const typed = (value: string) => ({ json: `{"type":"${kind}","value":${value}}` })
  const trimmed = text.trim()
  switch (kind) {
    case 'string': return typed(JSON.stringify(text))
    case 'bool': return typed(trimmed === 'true' ? 'true' : 'false')
    case 'null': return typed('null')
    case 'number':
    case 'decimal': {
      // A number without a type keeps its value, and only a decimal also the zeros at its end.
      if (isJsonNumber(trimmed)) return kind === 'decimal' ? typed(JSON.stringify(trimmed)) : { json: `{"value":${trimmed}}` }
      if (trimmed === '') return { error: 'Enter a number, such as 249.90.' }
      const comma = trimmed.replace(',', '.')
      return { error: isJsonNumber(comma)
        ? `"${shorten(trimmed)}" is not a number. Use a point: ${shorten(comma)}.`
        : `"${shorten(trimmed)}" is not a number. Use only digits and a point, such as 1249.90.` }
    }
    case 'date':
      return /^\d{4}-\d\d-\d\d$/.test(trimmed) ? typed(JSON.stringify(trimmed)) : { error: 'Write the date as 2026-12-24.' }
    case 'datetime':
      return /^\d{4}-\d\d-\d\dT\d\d:\d\d/.test(trimmed) ? typed(JSON.stringify(trimmed)) : { error: 'Write date and time as 2026-12-24T18:00:00+01:00.' }
    case 'json':
      try {
        const value: unknown = JSON.parse(text)
        if (typeof value === 'object' && value !== null) return typed(trimmed)
        return { error: 'JSON is only for lists and objects. Choose another type for a single value.' }
      } catch {
        return { error: 'This is not valid JSON. Check quotes, commas and brackets, such as {"city": "Berlin"}.' }
      }
  }
}

/** The JSON object for a request, or the errors by the `id` of their rows. */
export function encodeVariables(drafts: Draft[]): Encoded {
  const errors = new Map<number, DraftError>()
  const names = new Set<string>()
  const fields: string[] = []
  for (const draft of drafts) {
    if (draft.name === '' && draft.text === '') continue
    if (draft.name === '') {
      errors.set(draft.id, { field: 'name', message: 'Give this variable a name, or remove it.' })
      continue
    }
    if (names.has(draft.name)) {
      errors.set(draft.id, { field: 'name', message: 'This name is there already. Change it, or remove one of the two.' })
      continue
    }
    names.add(draft.name)
    const value = encodeValue(draft)
    if ('error' in value) errors.set(draft.id, { field: 'text', message: value.error })
    else fields.push(`${JSON.stringify(draft.name)}:${value.json}`)
  }
  return errors.size > 0 ? { ok: false, errors } : { ok: true, json: `{${fields.join(',')}}` }
}

