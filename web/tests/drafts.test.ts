import { expect, test } from 'vitest'
import { createDrafts } from '../src/lib/drafts.ts'

const typed = (text: string) => [{ id: 1, name: 'approved', kind: 'string' as const, text }]

test('each task keeps its own drafts', () => {
  const drafts = createDrafts()
  drafts.keep('a', typed('yes'))
  drafts.keep('b', typed('no'))
  expect(drafts.of('a')).toEqual(typed('yes'))
  expect(drafts.of('b')).toEqual(typed('no'))
  expect(drafts.of('c')).toEqual([])
})

test('a task that is completed or gone has none, and others keep theirs', () => {
  const drafts = createDrafts()
  drafts.keep('a', typed('yes'))
  drafts.keep('b', typed('no'))
  drafts.drop('a')
  expect(drafts.of('a')).toEqual([])
  expect(drafts.of('b')).toEqual(typed('no'))
})

test('only the latest tasks are kept', () => {
  const drafts = createDrafts(2)
  drafts.keep('a', typed('1'))
  drafts.keep('b', typed('2'))
  drafts.keep('a', typed('3'))
  drafts.keep('c', typed('4'))
  expect(drafts.of('b')).toEqual([])
  expect(drafts.of('a')).toEqual(typed('3'))
  drafts.keep('a', [])
  drafts.keep('d', typed('5'))
  expect(drafts.of('c')).toEqual(typed('4'))
})
