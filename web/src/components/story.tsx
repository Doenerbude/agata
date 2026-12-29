import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import type { NextStep, RetryTarget, Story } from '../lib/story.ts'
import { Icon } from './icons.tsx'
import { Button, buttonClass, Fact, Facts, Plain, StatusBadge, Time } from './ui.tsx'

interface Props {
  story: Story
  /** The next step, and below it what else can be done. */
  steps?: ReactNode
  /** More rows for the table of facts. */
  facts?: ReactNode
}

/** Whether a message can need more than its box, which has 11 lines of about 40 characters. */
const isLong = (text: string) => text.length > 250 || text.split('\n').length > 7

/** The upper part of the details card: what happened, why, what next. */
export function StoryView({ story, steps, facts }: Props) {
  const { status, element, elementId, title, why, message, topic, at, next, rest } = story
  return (
    <div className="px-5.5 py-5">
      <div className="pr-8 xl:pr-0"><StatusBadge status={status} element={element} plain /></div>
      <h2 className="mt-2 text-[19px] leading-[26px] font-[650] tracking-[-0.005em]">{title}</h2>
      <p className="mt-1.5">{why}</p>
      {message && (
        <div className="mt-3.5 flex gap-2.5 rounded-md bg-sunk px-3 py-2.5">
          <Icon name="info" size={17} className="mt-0.5 text-ink-muted" />
          {/* Some browsers let the keyboard scroll only what can take the focus. */}
          <div role="group" aria-label={message.from} tabIndex={isLong(message.text) ? 0 : undefined} className="max-h-56 min-w-0 grow overflow-y-auto rounded-sm">
            <p className="font-semibold">{message.from}</p>
            <Plain>{message.text}</Plain>
            {message.code !== undefined && <div className="text-ink-muted"><Plain mono>{message.code}</Plain></div>}
          </div>
        </div>
      )}
      {next && <p className="mt-3.5">{next}</p>}
      {steps && <div className="mt-4.5 grid max-w-[348px] gap-1 empty:hidden">{steps}</div>}
      {rest && <p className="mt-3.5 text-ink-muted">{rest}</p>}
      {(topic !== undefined || at || elementId !== undefined || facts) && (
        <div className="mt-5">
          <Facts>
            {topic !== undefined && <Fact label="Topic"><Plain mono>{topic}</Plain></Fact>}
            {at && <Fact label={at.label}><Time value={at.time} /></Fact>}
            {elementId !== undefined && <Fact label="Element ID"><Plain mono>{elementId}</Plain></Fact>}
            {facts}
          </Facts>
        </div>
      )}
    </div>
  )
}

/** The one main button of a details card. */
export function MainStep({ action, onRetry, onCancel }: { action: NextStep | undefined; onRetry: (target: RetryTarget) => void; onCancel?: () => void }) {
  switch (action?.kind) {
    case 'retry': return <Button variant="primary" icon="retry" className="min-h-10.5!" aria-label={`Try again: ${action.target.element}`} onClick={() => onRetry(action.target)}>Try again</Button>
    case 'task': return <Link to="/tasks/$id" params={{ id: action.id }} className={`${buttonClass('primary')} min-h-10.5!`}><Icon name="tasks" />Open the task</Link>
    case 'cancel': return onCancel && <Button icon="cancel" className="min-h-10.5!" onClick={onCancel}>Cancel instance</Button>
    default: return undefined
  }
}
