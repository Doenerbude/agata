// Writes src/lib/api-types.ts from docs/openapi.json: `npm run types`. A test checks that the
// file is up to date. An own script, because the usual generators need the old compiler API,
// which TypeScript 7 does not have.
import { readFileSync, writeFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

const literal = (value) => `'${String(value).replaceAll('\\', '\\\\').replaceAll("'", "\\'")}'`

function typeOf(schema) {
  if (schema === true || schema === undefined) return 'unknown'
  if (schema.$ref) return schema.$ref.split('/').at(-1)
  if (schema.enum) return schema.enum.map((v) => (typeof v === 'string' ? literal(v) : String(v))).join(' | ')
  const several = schema.oneOf ?? schema.anyOf
  if (several) return several.map(typeOf).join(' | ')
  if (schema.allOf) return schema.allOf.map(typeOf).join(' & ')
  if (Array.isArray(schema.type)) return schema.type.map((type) => typeOf({ ...schema, type })).join(' | ')
  switch (schema.type) {
    case 'string': return 'string'
    case 'integer':
    case 'number': return 'number'
    case 'boolean': return 'boolean'
    case 'null': return 'null'
    case 'array': return `Array<${typeOf(schema.items)}>`
    case 'object': return objectOf(schema)
    default: return 'unknown'
  }
}

function objectOf(schema) {
  if (!schema.properties) return `Record<string, ${typeOf(schema.additionalProperties)}>`
  const required = new Set(schema.required)
  const fields = Object.entries(schema.properties).map(([name, field]) =>
    `${/^\w+$/.test(name) ? name : literal(name)}${required.has(name) ? '' : '?'}: ${typeOf(field)}`)
  return `{ ${fields.join('; ')} }`
}

export function generate(document) {
  const types = Object.entries(document.components.schemas)
    .map(([name, schema]) => `export type ${name} = ${typeOf(schema)}\n`)
  return `// Generated from docs/openapi.json by \`npm run types\`. Do not edit.\n\n${types.join('\n')}`
}

export const target = new URL('../src/lib/api-types.ts', import.meta.url)
export const read = () => generate(JSON.parse(readFileSync(new URL('../../docs/openapi.json', import.meta.url), 'utf8')))

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) writeFileSync(target, read())
