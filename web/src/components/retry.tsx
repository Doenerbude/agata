import { useMutation, useQueryClient } from '@tanstack/react-query'
import { useState, type FormEvent, type ReactNode } from 'react'
import { putJson } from '../lib/api.ts'
import type { ChangedJob, ChangedTask } from '../lib/api-types.ts'
import { isGone, maxAttempts, parseAttempts, retryRequest, retryResult, type RetryKind } from '../lib/retry.ts'
import { Button, Dialog, inputClass, Plain, Problem, Time } from './ui.tsx'

export interface RetryTarget {
  kind: RetryKind
  id: string
  element: string
  topic?: string | null
  lockExpiresAt?: string | null
}

export function RetryDialog({ target, onDone, onClose }: { target: RetryTarget; onDone: (message: ReactNode) => void; onClose: (rowIsGone: boolean) => void }) {
  const { kind, id, element, topic } = target
  const client = useQueryClient()
  const [text, setText] = useState('3')
  const [wrong, setWrong] = useState(false)
  const retry = useMutation({
    mutationFn: (attempts: number) => putJson<ChangedJob & ChangedTask>(...retryRequest(kind, id, attempts)),
    onSuccess: ({ lockExpiresAt }) => {
      const result = retryResult(kind, lockExpiresAt)
      onDone(kind === 'jobs'
        ? <>The server tries <Plain>{element}</Plain> again now. Refresh the page to see whether it has worked.</>
        : <>A worker can try <Plain>{element}</Plain> again {result.now ? 'now' : <>from <Time value={result.from} />, when its lock or pause ends</>}.</>)
      onClose(true)
    },
    // Also after an error: somebody else may have been faster.
    onSettled: () => {
      void client.invalidateQueries({ queryKey: ['list'] })
      void client.invalidateQueries({ queryKey: ['instance'] })
      void client.invalidateQueries({ queryKey: ['external-tasks'] })
    },
  })
  const pause = retryResult(kind, target.lockExpiresAt)
  const gone = isGone(retry.error)
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (retry.isPending) return
    const attempts = parseAttempts(text)
    setWrong(attempts === undefined)
    if (attempts !== undefined) retry.mutate(attempts)
  }
  return (
    <Dialog title={<>Try <Plain>{element}</Plain> again</>} onClose={() => onClose(gone)} busy={retry.isPending}>
      <form onSubmit={submit} className="space-y-4">
        {gone ? (
          <p role="alert" className="font-semibold">Nothing is left to try again: somebody was faster and it is done, or its process was canceled.</p>
        ) : (
          <>
            {kind === 'jobs'
              ? <p>The server runs it at once. If it fails again, the pauses of the model lie between the attempts.</p>
              : <p>The next worker that asks for the topic <Plain mono>{topic ?? '?'}</Plain> gets it{!pause.now && <>, but not before <Time value={pause.from} />, when its lock or pause ends</>}.</p>}
            <label className="block space-y-1">
              <span className="block text-label">Attempts</span>
              <input autoFocus inputMode="numeric" autoComplete="off" className={inputClass} value={text} aria-invalid={wrong || undefined} aria-describedby="attempts-hint" onChange={(e) => setText(e.target.value)} />
              <span id="attempts-hint" className={`block text-small ${wrong ? 'text-danger' : 'text-ink-muted'}`}>A whole number from 1 to {maxAttempts.toLocaleString('en')}. Correct the cause first.</span>
            </label>
            {retry.error && <Problem error={retry.error} />}
          </>
        )}
        <div className="flex flex-wrap justify-end gap-2">
          <Button aria-disabled={retry.isPending} onClick={() => !retry.isPending && onClose(gone)}>Close</Button>
          {!gone && <Button type="submit" variant="primary" aria-disabled={retry.isPending}>{retry.isPending ? 'Sending…' : 'Try again'}</Button>}
        </div>
      </form>
    </Dialog>
  )
}
