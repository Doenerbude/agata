import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import type { InstanceItem } from '../lib/api-types.ts'
import type { Pages } from '../lib/queries.ts'
import { instanceStatus } from '../lib/states.ts'
import type { RetryTarget } from '../lib/story.ts'
import { List, type Column } from './list.tsx'
import { MainStep, StoryView } from './story.tsx'
import { buttonClass, Fact, Loading, Plain, Problem, Short, StatusBadge, Time } from './ui.tsx'
import { useInstance } from './use-instance.ts'
import type { Selection } from './use-selection.ts'

interface ListProps {
  pages: Pages<InstanceItem>
  selection: Selection<InstanceItem>
  /** The list has only instances with a failure. The API does not say this for each. */
  failed?: boolean
  /** Leaves out the process, if it is the same for all. */
  ofOneProcess?: boolean
  empty: ReactNode
}

export function InstanceList({ pages, selection, failed = false, ofOneProcess = false, empty }: ListProps) {
  const process: Column<InstanceItem> = { title: 'Process', wide: true, cell: (i) => <Short>{`${i.definition.key}, version ${i.definition.version}`}</Short> }
  return (
    <List
      label="Instances"
      pages={pages}
      selection={selection}
      before={[{ title: 'State', width: 'w-32', cell: (i) => <StatusBadge status={instanceStatus(i, failed)} /> }]}
      linkTitle="Business key or ID"
      link={(i, props) => <Link to="/operate/instances/$id" params={{ id: i.id }} title={i.businessKey || i.id} {...props}><bdi>{i.businessKey || i.id}</bdi></Link>}
      columns={[
        ...(ofOneProcess ? [] : [process]),
        { title: 'Started', wide: true, width: 'w-42', cell: (i) => <Time value={i.startedAt} /> },
        { title: 'Ended', wide: true, width: 'w-42', cell: (i) => (i.endedAt ? <Time value={i.endedAt} /> : '–') },
      ]}
      empty={empty}
    />
  )
}

/** The chosen instance in the details card. It reads only this one. */
export function InstancePreview({ id, onRetry }: { id: string; onRetry: (target: RetryTarget) => void }) {
  const { query, instance, story, external } = useInstance(id)
  if (!instance || !story) return query.error ? <div className="px-4 pt-14 pb-4 xl:pt-4"><Problem error={query.error} onRetry={() => void query.refetch()} /></div> : <Loading what="the instance" />
  const hasStep = story.action !== undefined && story.action.kind !== 'cancel'
  return (
    <>
      {query.error && <div className="px-4 pt-14 xl:pt-4"><Problem error={query.error} onRetry={() => void query.refetch()} /></div>}
      <StoryView
        story={story}
        steps={<>
          <MainStep action={story.action} onRetry={onRetry} />
          <Link to="/operate/instances/$id" params={{ id }} className={buttonClass(hasStep ? 'ghost' : 'secondary')}>Open instance</Link>
        </>}
        facts={<>
          {instance.businessKey && <Fact label="Business key"><Plain>{instance.businessKey}</Plain></Fact>}
          <Fact label="Process"><Plain>{instance.definition.key}</Plain>, version {instance.definition.version}</Fact>
          <Fact label="Started"><Time value={instance.startedAt} /></Fact>
          <Fact label="Instance ID"><Plain mono>{id}</Plain></Fact>
        </>}
      />
      {external.error && <div className="px-4 pb-4"><Problem error={external.error} onRetry={() => void external.refetch()} /></div>}
    </>
  )
}

/** The details card while there is nothing to show. */
export const NothingChosen = ({ children }: { children: ReactNode }) => <p className="px-5.5 py-5 text-ink-muted">{children}</p>
