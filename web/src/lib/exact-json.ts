// JSON without the loss of digits: `JSON.parse` rounds whole numbers above 2^53 and turns 1.10 into 1.1.

/** A number as it was written. */
export class ExactNumber {
  readonly text: string
  constructor(text: string) {
    this.text = text
  }
}

/** Objects are maps, so that names such as `__proto__` or `2` need no special care. */
export type ExactJson = null | boolean | string | ExactNumber | ExactJson[] | Map<string, ExactJson>

const NUMBER = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/

export const isJsonNumber = (text: string) => NUMBER.test(text)

export function parseExact(text: string): ExactJson {
  // Every string gets an "s" in front and every number becomes a string with an "n".
  const marked = text.replace(/"[^"\\]*(?:\\[^][^"\\]*)*"|-?\d[\d.eE+-]*/g, (token) => {
    if (token.startsWith('"')) return `"s${token.slice(1)}`
    if (!isJsonNumber(token)) throw new SyntaxError('This number is not JSON')
    return `"n${token}"`
  })
  return unmark(JSON.parse(marked))
}

function unmark(value: unknown): ExactJson {
  if (typeof value === 'string') return value.startsWith('n') ? new ExactNumber(value.slice(1)) : value.slice(1)
  if (Array.isArray(value)) return value.map(unmark)
  if (typeof value === 'object' && value !== null) {
    return new Map(Object.entries(value).map(([name, field]) => [name.slice(1), unmark(field)]))
  }
  return value as null | boolean
}

export function formatJson(value: ExactJson, indent = 2, margin = '\n'): string {
  if (value instanceof ExactNumber) return value.text
  const map = value instanceof Map
  if (!map && !Array.isArray(value)) return JSON.stringify(value)
  const [open, close] = map ? '{}' : '[]'
  const inner = margin + ' '.repeat(indent)
  const parts = map
    ? [...value].map(([name, field]) => `${JSON.stringify(name)}:${indent ? ' ' : ''}${formatJson(field, indent, inner)}`)
    : value.map((item) => formatJson(item, indent, inner))
  if (parts.length === 0) return `${open}${close}`
  return indent ? `${open}${inner}${parts.join(`,${inner}`)}${margin}${close}` : `${open}${parts.join(',')}${close}`
}
