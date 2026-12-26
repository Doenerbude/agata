import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useCallback, useMemo, useState, type ReactNode } from 'react'
import { Diagram } from '../components/diagram.tsx'
import { Button, Dialog, Fact, Facts, linkClass, Loading, PageTitle, Plain, Problem, Section, StatusBadge, Time } from '../components/ui.tsx'
import { useRetry } from '../components/use-retry.tsx'
import { VariableTable } from '../components/variables.tsx'
import { getJson, pathOf, postJson } from '../lib/api.ts'
import type { CanceledInstance, ExternalTaskItem, ExternalTaskPage, Instance, Waiting } from '../lib/api-types.ts'
import { marksOf } from '../lib/diagram.ts'
import { focusTitle } from '../lib/focus.ts'
import { ApiError } from '../lib/problems.ts'
import { useVariables } from '../lib/queries.ts'
import { instanceStatus, waitingStatus } from '../lib/states.ts'

export function InstancePage({ id }: { id: string }) {
  const client = useQueryClient()
  const [canceling, setCanceling] = useState(false)
  const query = useQuery({ queryKey: ['instance', id], queryFn: ({ signal }) => getJson<Instance>(pathOf('process-instances', id), signal) })
  const instance = query.data
  const workers = instance?.waiting.some((w) => w.waitsFor === 'worker') ?? false
  const external = useQuery({
    queryKey: ['external-tasks', id],
    queryFn: async ({ signal }) => {
      const load = (failed: object) => getJson<ExternalTaskPage>(`/external-tasks?${new URLSearchParams({ processInstanceId: id, limit: '100', ...failed })}`, signal)
      const { items, next } = await load({})
      // With more tasks than one page, those that have failed must not look as if they only waited.
      return next === undefined ? items : [...items, ...(await load({ failed: 'true' })).items]
    },
    enabled: workers,
  })
  const variables = useVariables(id)
  const retry = useRetry()
  const [selected, setSelected] = useState<string>()
  const [inDiagram, setInDiagram] = useState<(id: string) => boolean>()
  const onDrawn = useCallback((has: ((id: string) => boolean) | undefined) => setInDiagram(() => has), [])
  const tasks = useMemo(() => new Map(external.data?.map((task) => [task.id, task])), [external.data])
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

  if (!instance) {
    return query.error
      ? <><PageTitle title="Instance" /><Problem error={query.error} onRetry={() => void query.refetch()} /></>
      : <Loading what="the instance" />
  }
  const failed = instance.waiting.some((w) => waitingStatus(w, tasks.get(w.id)).icon === 'job-failed')
  const name = instance.businessKey || instance.id
  return (
    <>
      <PageTitle title="Instance" actions={<>
        <Button onClick={refresh}>Refresh</Button>
        {instance.endedAt == null && <Button onClick={() => setCanceling(true)}>Cancel instance</Button>}
      </>}>
        Instance <Plain>{name}</Plain>
      </PageTitle>
      {query.error && <Problem error={query.error} />}
      {retry.message}
      <Section title="Details">
        <Facts>
          <Fact label="State"><span role="status"><StatusBadge status={instanceStatus(instance, failed)} /></span></Fact>
          <Fact label="Process"><Link to="/operate/processes/$id" params={{ id: instance.definition.id }} className={linkClass}><Plain>{instance.definition.key}</Plain>, version {instance.definition.version}</Link></Fact>
          <Fact label="ID"><Plain mono>{instance.id}</Plain></Fact>
          <Fact label="Started"><Time value={instance.startedAt} /></Fact>
          {instance.endedAt && <Fact label="Ended"><Time value={instance.endedAt} /></Fact>}
        </Facts>
        {instance.stuck && <p className="border-t border-line px-4 py-2">This instance can never go on: only parallel joins wait, and no path can reach them. Cancel it, then correct the model.</p>}
      </Section>
      <Diagram definition={instance.definition} marks={marks} selected={selected} onSelect={setSelected} onDrawn={onDrawn} list={instance.endedAt == null ? waitingList : endedList} />
      {instance.endedAt == null && (
        <Section title="Waiting for">
          {instance.waiting.length === 0 && <p className="p-4 text-ink-muted">Nothing waits right now. Refresh the page to see how the process goes on.</p>}
          <ul>{instance.waiting.map((w) => <WaitingItem key={w.id} waiting={w} task={tasks.get(w.id)}
            stuck={instance.stuck}
            selected={selected === w.elementId}
            isMissing={inDiagram !== undefined && !inDiagram(w.elementId)}
            onShow={inDiagram?.(w.elementId) ? () => {
              setSelected(selected === w.elementId ? undefined : w.elementId)
              document.querySelector('[data-diagram]')?.scrollIntoView({ block: 'nearest' })
            } : undefined}
            onRetry={() => retry.open({
            kind: w.waitsFor === 'job' ? 'jobs' : 'external-tasks', id: w.id, element: w.elementId, topic: w.topic, lockExpiresAt: tasks.get(w.id)?.lockExpiresAt,
          })} />)}</ul>
          {instance.moreWaiting && <p className="border-t border-line px-4 py-2 text-ink-muted">More elements wait than these {instance.waiting.length}, and some of them can have failed. The oldest come first, and the diagram marks only these.</p>}
          {external.error && <Problem error={external.error} onRetry={() => void external.refetch()} />}
        </Section>
      )}
      <Section title="Variables"><VariableTable pages={variables} /></Section>
      {retry.dialog}
      {canceling && <Cancel id={id} name={name} onClose={close} />}
    </>
  )
}

const waitingList = 'The list "Waiting for" shows where the instance is.'
const endedList = 'The instance has ended, so nothing waits.'

const failedNext = 'Nobody tries it again by itself. Correct the cause, then try it again.'

interface WaitingProps {
  waiting: Waiting
  task?: ExternalTaskItem
  stuck: boolean
  selected: boolean
  /** There is a diagram, but without this element. */
  isMissing: boolean
  /** Only if the element is in the diagram. */
  onShow?: () => void
  onRetry: () => void
}

function WaitingItem({ waiting, task, stuck, selected, isMissing, onShow, onRetry }: WaitingProps) {
  const { elementId, elementType, waitsFor, job, topic, missingFlows } = waiting
  const status = waitingStatus(waiting, task, stuck)
  const lines: ReactNode[] = []
  if (waitsFor === 'user') lines.push(<>For a person: <Link to="/tasks/$id" params={{ id: waiting.id }} className={linkClass}>open the task</Link></>)
  else if (waitsFor === 'worker') lines.push(<>For a worker of the topic <Plain mono>{topic ?? '?'}</Plain></>)
  else if (waitsFor === 'job') lines.push('For the server, which goes on by itself')
  else if (waitsFor === 'paths') lines.push(missingFlows?.length ? <>For the paths <Plain mono>{missingFlows.join(', ')}</Plain>{waiting.moreMissingFlows && ' and more'}</> : 'For other paths')
  else lines.push(<>For <Plain>{waitsFor}</Plain></>)

  const retries = job?.retries ?? task?.retries
  if (retries != null && (job?.error || task?.retries != null || retries === 0)) lines.push(`${retries} ${retries === 1 ? 'attempt' : 'attempts'} left`)
  if (job?.nextAttemptAt) lines.push(<>Next attempt: <Time value={job.nextAttemptAt} /></>)
  if (task?.workerId && task.lockExpiresAt) lines.push(<>Worker <Plain mono>{task.workerId}</Plain>, until <Time value={task.lockExpiresAt} /></>)
  if (job?.error) lines.push(<><code>{job.error.code}</code> <Plain>{job.error.message}</Plain></>)
  if (task?.errorMessage) lines.push(<>Message of the worker: <Plain>{task.errorMessage}</Plain></>)
  if (isMissing) lines.push('The diagram does not have this element.')
  if (status.icon === 'job-failed') lines.push(failedNext)
  return (
    <li className={`grid gap-x-4 gap-y-1 border-t border-line px-4 py-2 first:border-t-0 sm:grid-cols-[14rem_1fr_auto] ${selected ? 'bg-selection' : ''}`}>
      <div><Plain className="font-semibold">{elementId}</Plain><div className="text-ink-muted"><Plain>{elementType}</Plain></div></div>
      <div>{lines.map((line, index) => <p key={index}>{line}</p>)}</div>
      <div className="flex flex-wrap items-start gap-2">
        <StatusBadge status={status} />
        {onShow && <Button aria-pressed={selected} aria-label={`Show in the diagram: ${elementId}`} onClick={onShow}>Show</Button>}
        {status.icon === 'job-failed' && <Button aria-label={`Try again: ${elementId}`} onClick={onRetry}>Try again</Button>}
      </div>
    </li>
  )
}

function Cancel({ id, name, onClose }: { id: string; name: string; onClose: () => void }) {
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
