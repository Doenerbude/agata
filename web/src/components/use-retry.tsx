import { useState, type ReactNode } from 'react'
import { focusTitle } from '../lib/focus.ts'
import { RetryDialog, type RetryTarget } from './retry.tsx'

/** "Try again" for one page. The dialog belongs to the page, because its row can go away while it is open. */
export function useRetry(): { open: (target: RetryTarget) => void; message: ReactNode; dialog: ReactNode } {
  const [target, setTarget] = useState<RetryTarget>()
  const [message, setMessage] = useState<ReactNode>()
  return {
    open: (next) => {
      setMessage(undefined)
      setTarget(next)
    },
    message: <div role="status">{message && <p className="border-l-3 border-action bg-surface px-4 py-2">{message}</p>}</div>,
    dialog: target && <RetryDialog key={target.id} target={target} onDone={setMessage} onClose={(rowIsGone) => {
      setTarget(undefined)
      focusTitle(!rowIsGone)
    }} />,
  }
}
