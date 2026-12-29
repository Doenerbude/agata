import { expect, test } from 'vitest'
import { chosenElement, isSettled, keptPick, shownRow } from '../src/lib/selection.ts'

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

test('the diagram follows what is wrong until somebody chooses an element', () => {
  expect(chosenElement(undefined, 'A')).toBe('A')
  expect(chosenElement(undefined, 'B')).toBe('B')
  expect(chosenElement('C', 'B')).toBe('C')
  // Chosen nothing on purpose.
  expect(chosenElement(null, 'B')).toBeUndefined()
})

test('several lists have their first row when each has loaded or failed', () => {
  const loading = { loaded: false, error: null }
  const loaded = { loaded: true, error: null }
  const failed = { loaded: false, error: new Error('x') }
  expect(isSettled([loaded, loading, loaded])).toBe(false)
  expect(isSettled([loaded, failed, loading])).toBe(false)
  expect(isSettled([loaded, failed, loaded])).toBe(true)
})
