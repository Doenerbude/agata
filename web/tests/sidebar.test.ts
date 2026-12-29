import { expect, test } from 'vitest'
import { readExpanded, writeExpanded } from '../src/lib/sidebar.ts'

function storage(): Pick<Storage, 'getItem' | 'setItem'> {
  const values = new Map<string, string>()
  return { getItem: (key) => values.get(key) ?? null, setItem: (key, value) => void values.set(key, value) }
}

test('the sidebar is a rail until somebody expands it, and the choice stays', () => {
  const store = storage()
  expect(readExpanded(() => store)).toBe(false)
  writeExpanded(true, () => store)
  expect(readExpanded(() => store)).toBe(true)
  writeExpanded(false, () => store)
  expect(readExpanded(() => store)).toBe(false)
})

test('a browser that refuses storage still has a sidebar', () => {
  const refuse = () => {
    throw new Error('SecurityError')
  }
  expect(readExpanded(refuse)).toBe(false)
  expect(() => writeExpanded(true, refuse)).not.toThrow()
  const full = { getItem: () => 'something else', setItem: refuse }
  expect(readExpanded(() => full)).toBe(false)
  expect(() => writeExpanded(true, () => full)).not.toThrow()
})
