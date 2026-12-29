import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { NothingChosen } from '../components/instances.tsx'
import { More } from '../components/list.tsx'
import { OperatePages } from '../components/shell.tsx'
import { StateIcon } from '../components/state-icons.tsx'
import { MainStep, StoryView } from '../components/story.tsx'
import { buttonClass, cardClass, Fact, Loading, PageTitle, Plain, Problem, Refresh, Short, Time } from '../components/ui.tsx'
import { useRetry } from '../components/use-retry.tsx'
import { useRows } from '../components/use-rows.ts'
import { useSelection, type Selection } from '../components/use-selection.ts'
import { DetailsCard, Workspace } from '../components/workspace.tsx'
import type { Definition, ExternalTaskItem, InstanceItem, JobItem } from '../lib/api-types.ts'
import { useList, type Pages } from '../lib/queries.ts'
import { isSettled } from '../lib/selection.ts'
import { failedJob, failedTask, stuckStory, type Story } from '../lib/story.ts'
import { formatAge } from '../lib/time.ts'

const few = 20

/** One problem in the list, whatever it comes from. */
interface Entry {
  id: string
  story: Story
  definition?: Definition | null
  instance?: string | null
  name?: string | null
  since: { label: 'Created' | 'Started'; time: string }
}

const ofTask = (t: ExternalTaskItem): Entry => ({ id: t.id, story: failedTask(t), definition: t.definition, instance: t.processInstanceId, name: t.businessKey, since: { label: 'Created', time: t.createdAt } })
const ofJob = (j: JobItem): Entry => ({ id: j.id, story: failedJob(j, j.elementId ?? 'Job'), definition: j.definition, instance: j.processInstanceId, since: { label: 'Created', time: j.createdAt } })
const ofInstance = (i: InstanceItem): Entry => ({ id: i.id, story: stuckStory, definition: i.definition, instance: i.id, name: i.businessKey, since: { label: 'Started', time: i.startedAt } })

/** Everything that does not go on without a person. */
export function ProblemsPage() {
  const tasks = useList<ExternalTaskItem>('external-tasks', new URLSearchParams({ failed: 'true' }), few)
  const jobs = useList<JobItem>('jobs', new URLSearchParams({ failed: 'true' }), few)
  const stuck = useList<InstanceItem>('process-instances', new URLSearchParams({ stuck: 'true' }), few)
  const groups = [
    { title: 'Failed external tasks', what: 'external tasks', empty: 'No external task has failed.', pages: tasks, entries: tasks.items.map(ofTask) },
    { title: 'Failed jobs', what: 'jobs', empty: 'No job has failed.', pages: jobs, entries: jobs.items.map(ofJob) },
    { title: 'Stuck instances', what: 'stuck instances', empty: 'No instance is stuck.', pages: stuck, entries: stuck.items.map(ofInstance) },
  ]
  const entries = groups.flatMap((group) => group.entries)
  const selection = useSelection('problems', entries, isSettled(groups.map((group) => group.pages)))
  const rows = useRows(entries.map((entry) => entry.id))
  const retry = useRetry(selection.uncover)
  const refresh = () => [tasks, jobs, stuck].forEach((pages) => pages.refresh())
  const chosen = selection.item
  return (
    <Workspace
      header={<PageTitle title="Problems" above={<OperatePages />} below="What does not go on without a person." actions={<Refresh onClick={refresh} />} />}
      aside={<>
        <DetailsCard label="Chosen problem" open={selection.isPicked} onClose={selection.close}>
          {chosen ? (
            <StoryView
              key={chosen.id}
              story={chosen.story}
              steps={<>
                <MainStep action={chosen.story.action} onRetry={retry.open} />
                {chosen.instance && <Link to="/operate/instances/$id" params={{ id: chosen.instance }} className={buttonClass(chosen.story.action?.kind === 'retry' ? 'ghost' : 'secondary')}>Open instance</Link>}
              </>}
              facts={<>
                {chosen.name && <Fact label="Business key"><Plain>{chosen.name}</Plain></Fact>}
                {chosen.definition && <Fact label="Process"><Plain>{chosen.definition.key}</Plain>, version {chosen.definition.version}</Fact>}
                <Fact label={chosen.since.label}><Time value={chosen.since.time} /></Fact>
                {chosen.instance && <Fact label="Instance ID"><Plain mono>{chosen.instance}</Plain></Fact>}
              </>}
            />
          ) : <NothingChosen>A problem that you choose in the list is shown here.</NothingChosen>}
        </DetailsCard>
        {retry.dialog}
      </>}
    >
      {retry.message}
      <div {...rows.list} className={`${cardClass} overflow-hidden pb-2`}>
        {groups.map(({ title, what, empty, pages, entries: own }) => (
          <Group key={title} title={title} what={what} empty={empty} pages={pages}>
            {own.map((entry) => <Row key={entry.id} entry={entry} selection={selection} props={rows.row(entry.id)} />)}
          </Group>
        ))}
      </div>
    </Workspace>
  )
}

function Group({ title, what, empty, pages, children }: { title: string; what: string; empty: string; pages: Pages<unknown>; children: ReactNode }) {
  return (
    <section aria-label={title}>
      <h2 className="px-5 pt-4 pb-1 text-label text-ink-muted">{title}</h2>
      {pages.loaded ? (
        <>
          {pages.items.length === 0 && !pages.more && <p className="px-5 pb-2">{empty}</p>}
          <ul>{children}</ul>
          <More pages={pages} />
        </>
      ) : pages.error ? <div className="px-4 py-2"><Problem error={pages.error} onRetry={pages.refresh} /></div> : <Loading what={what} />}
    </section>
  )
}

function Row({ entry, selection, props }: { entry: Entry; selection: Selection<Entry>; props: ReturnType<ReturnType<typeof useRows>['row']> }) {
  const { story, definition, name, since } = entry
  const isShown = selection.item?.id === entry.id
  const muted = isShown ? '' : 'text-ink-muted'
  return (
    <li>
      <button type="button" {...props} aria-pressed={isShown} onClick={() => selection.pick(entry)}
        className={`grid w-full grid-cols-[auto_minmax(0,1fr)] items-start gap-x-3.5 gap-y-1 px-5 py-3 text-left focus-visible:-outline-offset-2 md:grid-cols-[auto_minmax(0,1fr)_12rem] ${isShown ? 'bg-selection text-on-selection [--icon-cut:var(--selection)]' : 'hover:bg-hover'}`}>
        <StateIcon state="incident" size={18} className="mt-0.5 text-state-incident" />
        <span className="min-w-0">
          <span className="block text-heading !font-semibold"><Short>{story.message?.text ?? story.title}</Short></span>
          <span className={`block ${muted}`}><Short>{[definition?.key, story.element ?? name].filter(Boolean).join(', ')}</Short></span>
        </span>
        <span className="col-start-2 md:col-start-3">
          <span className="block font-medium">{story.status.label}</span>
          <span className={`block text-label !font-normal ${muted}`}>{since.label} {formatAge(since.time)}</span>
        </span>
      </button>
    </li>
  )
}
