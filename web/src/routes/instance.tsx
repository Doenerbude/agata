import { useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useMemo, useState, type ReactNode } from 'react'
import { CancelDialog } from '../components/cancel.tsx'
import { Diagram } from '../components/diagram.tsx'
import { Back } from '../components/shell.tsx'
import { MainStep, StoryView } from '../components/story.tsx'
import { Button, Fact, linkClass, Loading, Page, PageTitle, Plain, Problem, Refresh, Section, StatusBadge, Time } from '../components/ui.tsx'
import { useInstance } from '../components/use-instance.ts'
import { useRetry } from '../components/use-retry.tsx'
import { useIsWide } from '../components/use-selection.ts'
import { VariableList } from '../components/variables.tsx'
import { SideCard, Workspace } from '../components/workspace.tsx'
import type { ExternalTaskItem, Waiting } from '../lib/api-types.ts'
import { marksOf } from '../lib/diagram.ts'
import { focusTitle } from '../lib/focus.ts'
import { useVariables } from '../lib/queries.ts'
import { chosenElement } from '../lib/selection.ts'
import { activityOf, isJob, waitingStatus } from '../lib/states.ts'
import { withNames } from '../lib/story.ts'
import type { Drawing } from '../lib/viewer.ts'

const back = <Back to="/operate/instances">All instances</Back>

export function InstancePage({ id }: { id: string }) {
  const client = useQueryClient()
  const [canceling, setCanceling] = useState(false)
  const { query, instance, external, tasks, story } = useInstance(id)
  const variables = useVariables(id)
  const isWide = useIsWide()
  const retry = useRetry()
  // `null`: somebody has chosen nothing.
  const [picked, setPicked] = useState<string | null>()
  const [drawing, setDrawing] = useState<Drawing>()
  const marks = useMemo(() => marksOf(instance?.waiting ?? [], tasks, instance?.stuck ?? false), [instance, tasks])
  const close = () => {
    setCanceling(false)
    // The button that opened the dialog goes away when the instance ends.
    if (instance?.endedAt != null) focusTitle()
  }
  const refresh = () => {
    void client.invalidateQueries({ queryKey: ['instance', id] })
    void client.invalidateQueries({ queryKey: ['external-tasks', id] })
    variables.refresh()
  }

  if (!instance || !story) {
    return (
      <Page>
        {query.error
          ? <><PageTitle title="Instance" above={back} /><Problem error={query.error} onRetry={() => void query.refetch()} /></>
          : <Loading what="the instance" />}
      </Page>
    )
  }
  const name = instance.businessKey || instance.id
  // The details card starts with what is wrong, so the diagram starts there too.
  const wrong = story.status.icon === 'incident' && story.element !== undefined && drawing?.has(story.element) ? story.element : undefined
  const selected = chosenElement(picked, wrong)
  const nameOf = (element: string) => drawing?.nameOf(element)
  const shown = withNames(story, nameOf)
  const activityName = (w: Waiting) => {
    const activity = activityOf(w, instance.waiting)
    return activity === undefined ? undefined : nameOf(activity) ?? activity
  }
  const retryInCard = isWide && story.action?.kind === 'retry' ? story.action.target.id : undefined
  const isOver = instance.endedAt != null
  const cancel = () => setCanceling(true)
  return (
    <Workspace
      asideFirst
      header={
        <PageTitle title="Instance" above={back}
          below={<>
            <span role="status"><StatusBadge status={story.status} plain /></span>
            <span><Link to="/operate/processes/$id" params={{ id: instance.definition.id }} className={linkClass}><Plain>{instance.definition.key}</Plain>, version {instance.definition.version}</Link></span>
            <span>Started <Time value={instance.startedAt} /></span>
          </>}
          actions={<>
            <Refresh onClick={refresh} />
            {!isOver && story.action?.kind !== 'cancel' && <Button variant="ghost" icon="cancel" onClick={cancel}>Cancel instance</Button>}
          </>}>
          <span className="sr-only">Instance </span><Plain>{name}</Plain>
        </PageTitle>
      }
      aside={
        <SideCard label="What happens in this instance">
          <StoryView story={shown}
            steps={<MainStep action={shown.action} onRetry={retry.open} onCancel={cancel} />}
            facts={<Fact label="Instance ID"><Plain mono>{instance.id}</Plain></Fact>} />
          {isWide && <div className="mt-auto border-t border-line px-5.5 pt-3.5 pb-4"><VariableList pages={variables} /></div>}
        </SideCard>
      }
    >
      {query.error && <Problem error={query.error} />}
      {retry.message}
      <Diagram tall definition={instance.definition} marks={marks} selected={selected} onSelect={(element) => setPicked(element ?? null)} onDrawn={setDrawing} list={isOver ? endedList : waitingList} />
      {!isOver && (
        <Section title="Waiting for">
          {instance.waiting.length === 0 && <p className="px-5 pb-4 text-ink-muted">Nothing waits right now. Refresh the page to see how the process goes on.</p>}
          <ul className="@container px-2 pb-2">{instance.waiting.map((w) => <WaitingItem key={w.id} waiting={w} name={nameOf(w.elementId)} task={tasks.get(w.id)}
            activity={activityName(w)}
            stuck={instance.stuck}
            selected={selected === w.elementId}
            isMissing={drawing !== undefined && !drawing.has(w.elementId)}
            hasRetryInCard={selected === w.elementId && retryInCard === w.id}
            onShow={drawing?.has(w.elementId) ? () => {
              setPicked(selected === w.elementId ? null : w.elementId)
              document.querySelector('[data-diagram]')?.scrollIntoView({ block: 'nearest' })
            } : undefined}
            onRetry={() => retry.open({
              kind: isJob(w) ? 'jobs' : 'external-tasks', id: w.id, element: nameOf(w.elementId) ?? w.elementId, topic: w.topic, lockExpiresAt: tasks.get(w.id)?.lockExpiresAt,
            })} />)}</ul>
          {instance.moreWaiting && <p className="px-5 pb-4 text-ink-muted">More elements wait than these {instance.waiting.length}, and some of them can have failed. The oldest come first, and the diagram marks only these.</p>}
          {external.error && <div className="px-4 pb-4"><Problem error={external.error} onRetry={() => void external.refetch()} /></div>}
        </Section>
      )}
      {!isWide && <section className="rounded-lg bg-surface px-5 py-4 shadow-card"><VariableList pages={variables} /></section>}
      {retry.dialog}
      {canceling && <CancelDialog id={id} name={name} onClose={close} />}
    </Workspace>
  )
}

const waitingList = 'The list "Waiting for" shows where the instance is.'
const endedList = 'The instance has ended, so nothing waits.'

const failedNext = 'Nobody tries it again by itself. Correct the cause, then try it again.'

interface WaitingProps {
  waiting: Waiting
  /** The name of the element in the model. */
  name?: string
  /** The activity to which a boundary event is attached. */
  activity?: string
  task?: ExternalTaskItem
  stuck: boolean
  selected: boolean
  /** There is a diagram, but without this element. */
  isMissing: boolean
  /** The details card beside the list has the same button. */
  hasRetryInCard: boolean
  /** Only if the element is in the diagram. */
  onShow?: () => void
  onRetry: () => void
}

function WaitingItem({ waiting, name, activity, task, stuck, selected, isMissing, hasRetryInCard, onShow, onRetry }: WaitingProps) {
  const { elementId, elementType, waitsFor, job, topic, messageName, missingFlows } = waiting
  const status = waitingStatus(waiting, task, stuck)
  const lines: ReactNode[] = []
  if (waitsFor === 'user') lines.push(<>For a person: <Link to="/tasks/$id" params={{ id: waiting.id }} className={linkClass}>open the task</Link></>)
  else if (waitsFor === 'worker') lines.push(<>For a worker of the topic <Plain mono>{topic ?? '?'}</Plain></>)
  else if (waitsFor === 'job') lines.push(status.icon === 'job-failed' ? 'For the server' : 'For the server, which goes on by itself')
  else if (waitsFor === 'timer') lines.push(job?.dueAt ? <>For a time: <Time value={job.dueAt} /></> : 'For a time')
  else if (waitsFor === 'message') lines.push(<>For the message <Plain mono>{messageName ?? '?'}</Plain></>)
  else if (waitsFor === 'paths') lines.push(missingFlows?.length ? <>For the paths <Plain mono>{missingFlows.join(', ')}</Plain>{waiting.moreMissingFlows && ' and more'}</> : 'For other paths')
  else lines.push(<>For <Plain>{waitsFor}</Plain></>)

  if (activity !== undefined) lines.push(<>Only as long as <Plain>{activity}</Plain> waits</>)

  const retries = job?.retries ?? task?.retries
  if (retries != null && (job?.error || task?.retries != null || retries === 0)) lines.push(`${retries} ${retries === 1 ? 'attempt' : 'attempts'} left`)
  // A timer that has not been tried yet has said its time already.
  if (job?.nextAttemptAt && (waitsFor !== 'timer' || job.error)) lines.push(<>Next attempt: <Time value={job.nextAttemptAt} /></>)
  if (task?.workerId && task.lockExpiresAt) lines.push(<>Worker <Plain mono>{task.workerId}</Plain>, until <Time value={task.lockExpiresAt} /></>)
  if (job?.error) lines.push(<><code>{job.error.code}</code> <Plain>{job.error.message}</Plain></>)
  if (task?.errorMessage) lines.push(<>Message of the worker: <Plain>{task.errorMessage}</Plain></>)
  if (isMissing) lines.push('The diagram does not have this element.')
  if (status.icon === 'job-failed') lines.push(failedNext)
  return (
    <li className={`grid gap-x-4 gap-y-1 rounded-md px-3 py-2 @2xl:grid-cols-[minmax(0,13rem)_minmax(0,1fr)_auto] ${selected ? 'bg-selection text-on-selection' : ''}`}>
      <div>
        <div className="font-semibold"><Plain>{name ?? elementId}</Plain></div>
        <div className={selected ? '' : 'text-ink-muted'}><Plain>{elementType}</Plain>{name !== undefined && <> <Plain mono>{elementId}</Plain></>}</div>
        <StatusBadge status={status} />
      </div>
      <div>{lines.map((line, index) => <p key={index}>{line}</p>)}</div>
      <div className="flex flex-wrap items-start gap-1">
        {onShow && <Button variant="ghost" aria-pressed={selected} aria-label={`Show in the diagram: ${name ?? elementId}`} onClick={onShow}>Show</Button>}
        {status.icon === 'job-failed' && !hasRetryInCard && <Button aria-label={`Try again: ${name ?? elementId}`} onClick={onRetry}>Try again</Button>}
      </div>
    </li>
  )
}
