import { readFileSync } from 'node:fs'
import { expect, test } from 'vitest'
// @ts-expect-error a script without types
import { generate, read, target } from '../scripts/api-types.mjs'

test('the types are those of docs/openapi.json (if not: npm run types)', () => {
  expect(readFileSync(target, 'utf8')).toBe(read())
})

test('optional, nullable, combined and unknown schemas', () => {
  const types = generate({ components: { schemas: { A: {
    type: 'object', required: ['a'],
    properties: { a: { type: ['string', 'null'] }, b: { oneOf: [{ $ref: '#/x/B' }, { type: 'null' }] }, c: {}, d: { type: 'object', additionalProperties: { type: 'array', items: { type: 'integer' } } } },
  } } } })
  expect(types).toContain('export type A = { a: string | null; b?: B | null; c?: unknown; d?: Record<string, Array<number>> }')
})
