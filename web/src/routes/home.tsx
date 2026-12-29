import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { Button, linkClass, Loading, PageTitle, Plain, Problem, Section, StatusBadge, Time } from '../components/ui.tsx'
import { SideCard, Workspace } from '../components/workspace.tsx'
import { getJson } from '../lib/api.ts'
import type { Info, InstanceItem, UserTask } from '../lib/api-types.ts'
import { useList, type Pages } from '../lib/queries.ts'
import { instanceStatus, taskStatus } from '../lib/states.ts'

const few = 5

/** Three short lists. The API has no counts, so there are none here. */
export function HomePage() {
  const failed = useList<InstanceItem>('process-instances', new URLSearchParams({ failed: 'true' }), few)
  const stuck = useList<InstanceItem>('process-instances', new URLSearchParams({ stuck: 'true' }), few)
  const tasks = useList<UserTask>('user-tasks', new URLSearchParams(), few)
  const info = useQuery({ queryKey: ['info'], queryFn: ({ signal }) => getJson<Info>('/info', signal), staleTime: Infinity })
  const refresh = () => [failed, stuck, tasks].forEach((pages) => pages.refresh())
  return (
    <Workspace
      header={<PageTitle title="What needs attention" below="Problems first, then the newest tasks." actions={<Button variant="ghost" icon="retry" onClick={refresh}>Refresh</Button>} />}
      aside={
        <SideCard label="Newest tasks">
          <div className="flex items-center justify-between gap-4 px-5.5 pt-5 pb-1"><h2 className="text-heading">Newest tasks</h2><Link to="/tasks" className={linkClass}>All tasks</Link></div>
          <Few pages={tasks} what="tasks" empty="No task is open.">
            {(t) => (
              <Row key={t.id} time={t.createdAt} badge={<StatusBadge status={taskStatus(t)} />}>
                <Link to="/tasks/$id" params={{ id: t.id }} className={rowLink}><Plain>{t.name || t.elementId}</Plain></Link>
              </Row>
            )}
          </Few>
          {info.data && <p className="mt-auto px-5.5 py-4 text-small text-ink-muted">Agata {info.data.version}, node <Plain mono>{info.data.node}</Plain></p>}
        </SideCard>
      }
    >
      <Section title="Failed instances" actions={<Link to="/operate/problems" className={linkClass}>All problems</Link>}>
        <Few pages={failed} what="failed instances" empty="Nothing has failed.">{(i) => <InstanceRow key={i.id} instance={i} failed />}</Few>
      </Section>
      <Section title="Stuck instances" actions={<Link to="/operate/instances" search={{ show: 'stuck' }} className={linkClass}>All stuck instances</Link>}>
        <Few pages={stuck} what="stuck instances" empty="No instance is stuck.">{(i) => <InstanceRow key={i.id} instance={i} />}</Few>
      </Section>
    </Workspace>
  )
}

const rowLink = 'rounded-sm font-semibold underline-offset-2 hover:underline'

function Few<T>({ pages, what, empty, children }: { pages: Pages<T>; what: string; empty: string; children: (item: T) => ReactNode }) {
  if (!pages.loaded) return pages.error ? <div className="px-4 py-2"><Problem error={pages.error} onRetry={pages.refresh} /></div> : <Loading what={what} />
  if (pages.items.length === 0) return <p className="px-5.5 pb-4 text-ink-muted">{empty}</p>
  return <ul className="px-2 pb-2">{pages.items.map(children)}</ul>
}

function Row({ children, badge, time }: { children: ReactNode; badge: ReactNode; time: string }) {
  return (
    <li className="flex min-h-row flex-wrap items-center gap-x-4 rounded-md px-3 py-1.5 hover:bg-hover">
      <span className="min-w-0 grow">{children}</span>
      {badge}
      <span className="text-ink-muted"><Time value={time} /></span>
    </li>
  )
}

const InstanceRow = ({ instance, failed }: { instance: InstanceItem; failed?: boolean }) => (
  <Row time={instance.startedAt} badge={<StatusBadge status={instanceStatus(instance, failed)} />}>
    <Link to="/operate/instances/$id" params={{ id: instance.id }} className={rowLink}><Plain>{instance.businessKey || instance.id}</Plain></Link>
  </Row>
)
