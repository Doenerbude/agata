import { useMutation, useQueryClient } from '@tanstack/react-query'
import { pathOf, postJson } from '../lib/api.ts'
import type { CanceledInstance } from '../lib/api-types.ts'
import { focusTitle } from '../lib/focus.ts'
import { ApiError } from '../lib/problems.ts'
import { Button, Dialog, Plain, Problem } from './ui.tsx'

export function CancelDialog({ id, name, onClose }: { id: string; name: string; onClose: () => void }) {
  const client = useQueryClient()
  const cancel = useMutation({
    mutationFn: () => postJson<CanceledInstance>(pathOf('process-instances', id, '/cancel')),
    onSuccess: () => {
      onClose()
      focusTitle()
    },
    // Also after an error: somebody else may have been faster.
    onSettled: () => {
      void client.invalidateQueries({ queryKey: ['instance', id] })
      void client.invalidateQueries({ queryKey: ['list'], refetchType: 'none' })
    },
  })
  // The page has shown the instance, so it is not unknown: it has ended in the meantime.
  const ended = cancel.error instanceof ApiError && cancel.error.code === 'no-such-instance'
  return (
    <Dialog title={<>Cancel instance <Plain>{name}</Plain></>} onClose={onClose} busy={cancel.isPending}>
      <p>The process stops, and its open tasks are gone. This cannot be undone. Its variables stay readable.</p>
      {ended ? <p role="alert" className="font-semibold">This instance has already ended, so there is nothing to cancel.</p> : cancel.error && <Problem error={cancel.error} />}
      <div className="flex flex-wrap justify-end gap-2">
        <Button autoFocus aria-disabled={cancel.isPending} onClick={() => !cancel.isPending && onClose()}>{ended ? 'Close' : 'Keep it running'}</Button>
        {!ended && <Button variant="danger" aria-disabled={cancel.isPending} onClick={() => !cancel.isPending && cancel.mutate()}>{cancel.isPending ? 'Canceling…' : 'Cancel instance'}</Button>}
      </div>
    </Dialog>
  )
}
