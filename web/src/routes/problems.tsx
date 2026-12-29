import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { More } from '../components/list.tsx'
import { OperatePages } from '../components/shell.tsx'
import { Button, linkClass, Loading, PageTitle, Plain, Problem, Section, StatusBadge, Time } from '../components/ui.tsx'
import { useRetry } from '../components/use-retry.tsx'
import type { Definition, ExternalTaskItem, InstanceItem, JobItem } from '../lib/api-types.ts'
import { useList, type Pages } from '../lib/queries.ts'
import { instanceStatus } from '../lib/states.ts'
import { formatAge } from '../lib/time.ts'

const few = 20
const failed = { icon: 'job-failed', label: 'Failed' } as const

/** Everything that does not go on without a person. */
export function ProblemsPage() {
  const tasks = useList<ExternalTaskItem>('external-tasks', new URLSearchParams({ failed: 'true' }), few)
  const jobs = useList<JobItem>('jobs', new URLSearchParams({ failed: 'true' }), few)
  const stuck = useList<InstanceItem>('process-instances', new URLSearchParams({ stuck: 'true' }), few)
  const retry = useRetry()
  const refresh = () => [tasks, jobs, stuck].forEach((pages) => pages.refresh())
  return (
    <>
      <PageTitle title="Problems" above={<OperatePages />} actions={<Button onClick={refresh}>Refresh</Button>} />
      {retry.message}
      <Section title="Failed external tasks">
        <Items pages={tasks} what="external tasks" empty="No external task has failed.">
          {(t) => (
            <Item key={t.id} title={t.elementId} definition={t.definition} instance={t.processInstanceId} name={t.businessKey} since={t.createdAt} badge={<StatusBadge status={failed} />}
              action={<Again element={t.elementId} onClick={() => retry.open({ kind: 'external-tasks', id: t.id, element: t.elementId, topic: t.topic, lockExpiresAt: t.lockExpiresAt })} />}>
              <p>{t.errorMessage ? <Plain>{t.errorMessage}</Plain> : 'The worker sent no message.'}</p>
              <p className="text-ink-muted">Topic <Plain mono>{t.topic}</Plain></p>
            </Item>
          )}
        </Items>
      </Section>
      <Section title="Failed jobs">
        <Items pages={jobs} what="jobs" empty="No job has failed.">
          {(j) => {
            const element = j.elementId ?? 'Job'
            return (
              <Item key={j.id} title={element} definition={j.definition} instance={j.processInstanceId} since={j.createdAt} badge={<StatusBadge status={failed} />}
                action={<Again element={element} onClick={() => retry.open({ kind: 'jobs', id: j.id, element })} />}>
                {j.error ? <p><Plain>{j.error.message}</Plain> <code className="text-ink-muted">{j.error.code}</code></p> : <p>The server kept no message.</p>}
              </Item>
            )
          }}
        </Items>
      </Section>
      <Section title="Stuck instances">
        <Items pages={stuck} what="stuck instances" empty="No instance is stuck.">
          {(i) => (
            <Item key={i.id} title={i.businessKey || i.id} definition={i.definition} instance={i.id} since={i.startedAt} badge={<StatusBadge status={instanceStatus(i)} />}>
              <p>Only parallel joins wait, and no path can reach them. Open the instance to see which ones, cancel it, and correct the model.</p>
            </Item>
          )}
        </Items>
      </Section>
      {retry.dialog}
    </>
  )
}

function Items<T>({ pages, what, empty, children }: { pages: Pages<T>; what: string; empty: string; children: (item: T) => ReactNode }) {
  if (!pages.loaded) return pages.error ? <Problem error={pages.error} onRetry={pages.refresh} /> : <Loading what={what} />
  return (
    <>
      {pages.items.length === 0 && !pages.more && <p className="p-4 text-ink-muted">{empty}</p>}
      <ul>{pages.items.map(children)}</ul>
      <More pages={pages} />
    </>
  )
}

const Again = ({ element, onClick }: { element: string; onClick: () => void }) => <Button aria-label={`Try again: ${element}`} onClick={onClick}>Try again</Button>

interface ItemProps {
  title: string
  definition?: Definition | null
  instance?: string | null
  name?: string | null
  since: string
  badge: ReactNode
  action?: ReactNode
  children: ReactNode
}

function Item({ title, definition, instance, name, since, badge, action, children }: ItemProps) {
  return (
    <li className="grid gap-x-4 gap-y-1 border-t border-line px-4 py-2 first:border-t-0 sm:grid-cols-[14rem_1fr_auto]">
      <div className="min-w-0">
        <Plain className="font-semibold">{title}</Plain>
        {definition && <div className="text-ink-muted"><Plain>{definition.key}</Plain>, version {definition.version}</div>}
        {badge}
      </div>
      <div className="min-w-0 space-y-1">
        {children}
        <p>
          <span className="text-ink-muted">Created {formatAge(since)}, <Time value={since} /></span>
          {instance && <> · <Link to="/operate/instances/$id" params={{ id: instance }} className={linkClass}>Open instance{name && <> <Plain>{name}</Plain></>}</Link></>}
        </p>
      </div>
      {action && <div>{action}</div>}
    </li>
  )
}
