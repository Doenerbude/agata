// Small building blocks in the style "Agate" (docs/04-design-system.md). Native elements do the rest.
import { useEffect, useId, useLayoutEffect, useRef, type ButtonHTMLAttributes, type ReactNode } from 'react'
import { canRepeat, explain } from '../lib/problems.ts'
import type { Status } from '../lib/states.ts'
import { formatTime } from '../lib/time.ts'
import { StateIcon, type AgataState } from './state-icons.tsx'

const buttonBase = 'inline-flex min-h-control items-center justify-center rounded-md border px-3 py-0.5 text-body-strong transition-colors duration-(--duration-fast) disabled:cursor-not-allowed'
const variants = {
  primary: 'border-transparent bg-action text-on-action enabled:hover:bg-action-hover enabled:active:bg-action-pressed disabled:bg-sunk disabled:text-ink-disabled',
  secondary: 'border-line-strong bg-surface text-ink enabled:hover:bg-hover disabled:text-ink-disabled',
  danger: 'border-transparent bg-danger text-on-danger enabled:hover:bg-danger-hover enabled:active:bg-danger-pressed disabled:bg-sunk disabled:text-ink-disabled',
}

export function Button({ variant = 'secondary', className = '', ...props }: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: keyof typeof variants }) {
  return <button type="button" className={`${buttonBase} ${variants[variant]} ${className}`} {...props} />
}

export const linkClass = 'text-action underline-offset-2 hover:underline'
export const inputClass = 'min-h-control w-full rounded-md border border-line-strong bg-surface px-2 text-ink aria-invalid:border-danger'

/** A text from a model or a user: its direction stays inside, and it never becomes HTML. */
export function Plain({ children, mono = false, className = '' }: { children: string; mono?: boolean; className?: string }) {
  return <bdi className={`${mono ? 'font-mono text-code' : ''} wrap-anywhere whitespace-pre-wrap ${className}`}>{children}</bdi>
}

/** The same on one line. The whole text is in the tooltip and on the page of the object. */
export function Short({ children, mono = false }: { children: string; mono?: boolean }) {
  return <bdi title={children} className={`block truncate ${mono ? 'font-mono text-code' : ''}`}>{children}</bdi>
}

export function Time({ value }: { value: string }) {
  return <time dateTime={value} title={value} className="whitespace-nowrap">{formatTime(value)}</time>
}

const tones: Record<AgataState, string> = {
  'active': 'text-state-active',
  'suspended': 'text-state-suspended',
  'completed': 'text-state-completed',
  'canceled': 'text-state-canceled',
  'incident': 'text-state-incident',
  'job-waiting': 'text-job-waiting',
  'job-running': 'text-job-running',
  'job-retrying': 'text-job-retrying',
  'job-failed': 'text-job-failed',
  'task-unassigned': 'text-task-unassigned',
  'task-mine': 'text-task-mine',
  'task-others': 'text-task-others',
  'task-due-soon': 'text-task-due-soon',
  'task-overdue': 'text-task-overdue',
}

export function StatusBadge({ status: { icon, label } }: { status: Status }) {
  return (
    <span className={`inline-flex items-center gap-1.5 whitespace-nowrap text-label ${icon ? tones[icon] : 'text-ink-muted'}`}>
      {icon && <StateIcon state={icon} />}
      <bdi>{label}</bdi>
    </span>
  )
}

let firstPage = true

/** The heading of a page. It takes the focus if the link that led here is gone, but not when the browser opens the UI. */
export function PageTitle({ title, children, actions }: { title: string; children?: ReactNode; actions?: ReactNode }) {
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    document.title = `${title} · Agata`
    if (!firstPage && document.activeElement === document.body) heading.current?.focus({ preventScroll: true })
    firstPage = false
  }, [title])
  return (
    <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
      <h1 ref={heading} tabIndex={-1} className="min-w-0 text-title">{children ?? title}</h1>
      {actions && <div className="flex flex-wrap gap-2">{actions}</div>}
    </div>
  )
}

export function Section({ title, children, actions }: { title: string; children: ReactNode; actions?: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="border border-line bg-surface">
      <div className="flex min-h-10 flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-1">
        <h2 id={id} className="text-heading">{title}</h2>
        {actions}
      </div>
      {children}
    </section>
  )
}

export const Facts = ({ children }: { children: ReactNode }) => (
  <dl className="grid grid-cols-[minmax(6rem,auto)_1fr] gap-x-4 gap-y-1 p-4">{children}</dl>
)

export const Fact = ({ label, children }: { label: string; children: ReactNode }) => (
  <>
    <dt className="text-ink-muted">{label}</dt>
    <dd className="min-w-0">{children}</dd>
  </>
)

export const Page = ({ children }: { children: ReactNode }) => <div className="mx-auto max-w-6xl space-y-4 p-4">{children}</div>

export const Loading = ({ what }: { what: string }) => <p role="status" className="p-4 text-ink-muted">Loading {what}…</p>

/** Says what happened and what to do next. `onRetry` only for requests that change nothing. */
export function Problem({ error, onRetry }: { error: unknown; onRetry?: () => void }) {
  const { what, next, detail } = explain(error)
  const elementId = error instanceof Object && 'elementId' in error && typeof error.elementId === 'string' ? error.elementId : undefined
  return (
    <div role="alert" className="space-y-1 border-l-3 border-danger bg-surface px-4 py-2">
      <p className="font-semibold text-danger"><Plain>{what}</Plain></p>
      <p>{next}</p>
      {elementId !== undefined && <p>Element: <Plain mono>{elementId}</Plain></p>}
      {detail !== undefined && (
        <details>
          <summary className="cursor-pointer text-ink-muted">Message of the server</summary>
          <Plain mono>{detail}</Plain>
        </details>
      )}
      {onRetry && canRepeat(error) && <Button onClick={onRetry}>Try again</Button>}
    </div>
  )
}

/** One decision. The browser keeps the focus inside and gives it back. Escape closes it, but not
 * while it is `busy`, so that an error is always seen. */
export function Dialog({ title, children, onClose, busy = false }: { title: ReactNode; children: ReactNode; onClose: () => void; busy?: boolean }) {
  const dialog = useRef<HTMLDialogElement>(null)
  const id = useId()
  // A layout effect ends before the element is gone, so that the focus can go back.
  useLayoutEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])
  return (
    <dialog
      ref={dialog}
      aria-labelledby={id}
      onCancel={(event) => {
        event.preventDefault()
        if (!busy) onClose()
      }}
      // Browsers do not let a page refuse Escape twice in a row.
      onClose={() => (busy ? dialog.current?.showModal() : onClose())}
      className="m-auto w-[min(30rem,calc(100vw-2rem))] space-y-4 rounded-lg bg-raised p-4 text-ink shadow-dialog backdrop:bg-scrim"
    >
      <h2 id={id} className="text-heading">{title}</h2>
      {children}
    </dialog>
  )
}
