import { useState, type ReactNode } from 'react'
import { focusTitle } from '../lib/focus.ts'
import type { RetryTarget } from '../lib/story.ts'
import { RetryDialog } from './retry.tsx'

/** "Try again" for one page. The dialog belongs to the page, because its row can go away while it is open.
 * `onGone`: nothing is left to try again, and the page says so. */
export function useRetry(onGone?: () => void): { open: (target: RetryTarget) => void; message: ReactNode; dialog: ReactNode } {
  const [target, setTarget] = useState<RetryTarget>()
  const [message, setMessage] = useState<ReactNode>()
  return {
    open: (next) => {
      setMessage(undefined)
      setTarget(next)
    },
    message: <div role="status" className="empty:absolute">{message && <p className="rounded-md bg-selection px-3.5 py-2.5 text-on-selection">{message}</p>}</div>,
    dialog: target && <RetryDialog key={target.id} target={target} onDone={setMessage} onClose={(rowIsGone) => {
      setTarget(undefined)
      if (rowIsGone) onGone?.()
      focusTitle(!rowIsGone)
    }} />,
  }
}
