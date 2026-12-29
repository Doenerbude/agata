import { afterEach, expect, test, vi } from 'vitest'
import { focusTitle } from '../src/lib/focus.ts'

afterEach(() => vi.unstubAllGlobals())

/** A page whose dialog closes after some frames. Until then its heading cannot get the focus. */
function page(framesUntilClosed: number) {
  const frames: (() => void)[] = []
  const focus = vi.fn()
  const body = {}
  let left = framesUntilClosed
  vi.stubGlobal('requestAnimationFrame', (frame: () => void) => frames.push(frame))
  vi.stubGlobal('document', { body, activeElement: body, querySelector: (selector: string) => (selector === 'h1' ? { focus } : left > 0 ? {} : null) })
  const run = (count: number) => {
    for (let i = 0; i < count; i++) {
      frames.shift()?.()
      left--
    }
  }
  return { focus, run }
}

test('the heading gets the focus when the dialog is gone, not before', () => {
  const { focus, run } = page(2)
  focusTitle()
  run(2)
  expect(focus).not.toHaveBeenCalled()
  run(1)
  expect(focus).toHaveBeenCalledOnce()
})

test('a dialog that stays open keeps the focus', () => {
  const { focus, run } = page(1_000)
  focusTitle()
  run(1_001)
  expect(focus).not.toHaveBeenCalled()
})
