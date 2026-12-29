// Small building blocks in the style "Agate" (docs/04-design-system.md). Native elements do the rest.
import { useEffect, useId, useLayoutEffect, useRef, type ButtonHTMLAttributes, type ReactNode } from 'react'
import { canRepeat, explain } from '../lib/problems.ts'
import type { Status } from '../lib/states.ts'
import { formatTime } from '../lib/time.ts'
import { Icon, type IconName } from './icons.tsx'
import { StateIcon, type AgataState } from './state-icons.tsx'

const buttonBase = 'inline-flex min-h-control items-center justify-center gap-2 rounded-md px-3.5 py-1 text-body-strong transition-colors duration-(--duration-fast) disabled:cursor-not-allowed aria-disabled:cursor-not-allowed'
const variants = {
  primary: 'bg-action text-on-action not-disabled:hover:bg-action-hover not-disabled:active:bg-action-pressed disabled:bg-sunk disabled:text-ink-disabled',
  secondary: 'bg-sunk text-ink not-disabled:hover:bg-line disabled:text-ink-disabled',
  ghost: 'text-ink-muted not-disabled:hover:bg-hover not-disabled:hover:text-ink disabled:text-ink-disabled',
  danger: 'bg-danger text-on-danger not-disabled:hover:bg-danger-hover not-disabled:active:bg-danger-pressed disabled:bg-sunk disabled:text-ink-disabled',
}
export type ButtonVariant = keyof typeof variants

/** Also for links that look like a button. */
// oxlint-disable-next-line react/only-export-components
export const buttonClass = (variant: ButtonVariant = 'secondary') => `${buttonBase} ${variants[variant]}`

export function Button({ variant, className = '', icon, children, ...props }: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: ButtonVariant; icon?: IconName }) {
  return <button type="button" className={`${buttonClass(variant)} ${className}`} {...props}>{icon && <Icon name={icon} />}{children}</button>
}

/** Reads the page again. On a phone it is only an icon. */
export const Refresh = ({ onClick }: { onClick: () => void }) => <Button variant="ghost" icon="retry" onClick={onClick}><span className="max-md:sr-only">Refresh</span></Button>

/** A button with only an icon. The label is also its tooltip. */
export function IconButton({ label, icon, className = '', ...props }: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; icon: IconName }) {
  return (
    <button type="button" aria-label={label} title={label} {...props}
      className={`inline-flex size-control shrink-0 items-center justify-center rounded-md text-ink-muted transition-colors duration-(--duration-fast) hover:bg-hover hover:text-ink ${className}`}>
      <Icon name={icon} size={17} />
    </button>
  )
}

export const linkClass = 'rounded-sm font-medium text-action underline-offset-2 hover:underline'
export const inputClass = 'min-h-control w-full rounded-md border border-line-strong bg-surface px-2.5 text-ink hover:border-ink-muted aria-invalid:border-danger disabled:bg-sunk disabled:text-ink-disabled'

/** Filters and the pages of an area. The chosen one has `aria-current` or `aria-pressed`. */
export const pillClass = 'inline-flex min-h-[calc(var(--control-h)-6px)] items-center whitespace-nowrap rounded-full px-3 font-medium text-ink-muted transition-colors duration-(--duration-fast) hover:bg-hover hover:text-ink aria-[current]:bg-selection aria-[current]:font-semibold aria-[current]:text-on-selection aria-pressed:bg-selection aria-pressed:font-semibold aria-pressed:text-on-selection'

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

// Only states that need a person are filled, so that problems stand out.
const filled = new Map<AgataState, string>([
  ['incident', 'bg-state-incident-soft [--icon-cut:var(--state-incident-soft)]'],
  ['job-failed', 'bg-job-failed-soft [--icon-cut:var(--job-failed-soft)]'],
  ['task-overdue', 'bg-task-overdue-soft [--icon-cut:var(--task-overdue-soft)]'],
])

/** Color, icon and label, with the name of an element before it. `plain` is for headings, where the state needs no background of its own. */
export function StatusBadge({ status: { icon, label }, element, plain = false }: { status: Status; element?: string; plain?: boolean }) {
  const fill = icon && filled.get(icon)
  return (
    <span className={`inline-flex max-w-full items-center gap-1.5 align-middle text-label leading-5 ${fill && icon ? tones[icon] : ''} ${fill && !plain ? `min-h-5.5 rounded-full pr-2.25 pl-1.75 ${fill}` : ''}`}>
      {icon && <StateIcon state={icon} className={`shrink-0 ${tones[icon]}`} />}
      <span className={element === undefined ? 'truncate' : 'min-w-0'}>{element !== undefined && <><Plain>{element}</Plain>: </>}<bdi>{label}</bdi></span>
    </span>
  )
}

let firstPage = true

interface TitleProps {
  title: string
  children?: ReactNode
  /** The way back, or the pages of the area. */
  above?: ReactNode
  /** One line about the object. */
  below?: ReactNode
  actions?: ReactNode
}

/** The heading of a page. It takes the focus if the link that led here is gone, but not when the browser opens the UI. */
export function PageTitle({ title, children, above, below, actions }: TitleProps) {
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    document.title = `${title} · Agata`
    if (!firstPage && document.activeElement === document.body) heading.current?.focus({ preventScroll: true })
    firstPage = false
  }, [title])
  return (
    <header className="space-y-1 px-2">
      {above && <div className="-mx-2">{above}</div>}
      <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
        <div className="min-w-0">
          <h1 ref={heading} tabIndex={-1} className="rounded-sm text-title tracking-[-0.01em]">{children ?? title}</h1>
          {below && <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-ink-muted">{below}</div>}
        </div>
        {actions && <div className="flex flex-wrap gap-1">{actions}</div>}
      </div>
    </header>
  )
}

export const cardClass = 'rounded-lg bg-surface shadow-card'

/** A card with a heading. */
export function Section({ title, children, actions }: { title: string; children: ReactNode; actions?: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className={cardClass}>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-5 pt-3 pb-1">
        <h2 id={id} className="text-heading">{title}</h2>
        {actions}
      </div>
      {children}
    </section>
  )
}

export const Facts = ({ children }: { children: ReactNode }) => (
  <dl className="grid grid-cols-[minmax(6rem,8rem)_minmax(0,1fr)] gap-x-2.5 gap-y-3">{children}</dl>
)

export const Fact = ({ label, children }: { label: string; children: ReactNode }) => (
  <>
    <dt className="text-ink-muted">{label}</dt>
    <dd className="min-w-0">{children}</dd>
  </>
)

export const Page = ({ children }: { children: ReactNode }) => <div className="space-y-4 p-4">{children}</div>

export const Loading = ({ what }: { what: string }) => <p role="status" className="px-5 py-4 text-ink-muted">Loading {what}…</p>

/** Says what happened and what to do next. `onRetry` only for requests that change nothing. */
export function Problem({ error, onRetry }: { error: unknown; onRetry?: () => void }) {
  const { what, next, detail } = explain(error)
  const elementId = error instanceof Object && 'elementId' in error && typeof error.elementId === 'string' ? error.elementId : undefined
  return (
    <div role="alert" className="space-y-1 rounded-md bg-state-incident-soft px-3.5 py-2.5 text-ink">
      <p className="font-semibold text-danger"><Plain>{what}</Plain></p>
      <p>{next}</p>
      {elementId !== undefined && <p>Element: <Plain mono>{elementId}</Plain></p>}
      {detail !== undefined && (
        <details>
          <summary className="cursor-pointer rounded-sm">Message of the server</summary>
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
      className="m-auto w-[min(30rem,calc(100vw-2rem))] space-y-3.5 rounded-lg bg-raised p-6 text-ink shadow-dialog backdrop:bg-scrim"
    >
      <h2 id={id} className="text-heading">{title}</h2>
      {children}
    </dialog>
  )
}

/** Filters of which one is chosen. */
export function Pills<T extends string>({ label, options, value, onChoose }: { label: string; options: readonly (readonly [T, string])[]; value: T; onChoose: (value: T) => void }) {
  return (
    <div role="group" aria-label={label} className="flex flex-wrap gap-0.5">
      {options.map(([key, title]) => <button key={key} type="button" aria-pressed={key === value} className={pillClass} onClick={() => onChoose(key)}>{title}</button>)}
    </div>
  )
}
