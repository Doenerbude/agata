import { expect, test } from 'vitest'
import { keptPick, shownRow } from '../src/lib/selection.ts'

const rows = (...ids: string[]) => ids.map((id) => ({ id }))
const pick = { list: 'all', id: 'b' }

test('a pick stays while its row is in the list', () => {
  expect(keptPick(pick, 'all', rows('a', 'b'))).toBe(pick)
  expect(keptPick(pick, 'all', rows('new', 'a', 'b', 'c'))).toBe(pick)
  expect(keptPick(undefined, 'all', rows('a'))).toBeUndefined()
})

test('other filters drop a pick, also if they have the same row', () => {
  expect(keptPick(pick, 'active', rows('a', 'b'))).toBeUndefined()
})

test('a list that starts again, or that has lost the row, drops a pick', () => {
  expect(keptPick(pick, 'all', [])).toBeUndefined()
  expect(keptPick(pick, 'all', rows('a', 'c'))).toBeUndefined()
})

test('the card shows the pick, and without one the first row, but only where that is wanted', () => {
  expect(shownRow(rows('a', 'b'), pick, true)).toEqual({ id: 'b' })
  expect(shownRow(rows('a', 'b'), undefined, true)).toEqual({ id: 'a' })
  expect(shownRow(rows('a', 'b'), undefined, false)).toBeUndefined()
  expect(shownRow([], undefined, true)).toBeUndefined()
})
