import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react'
import { Back } from '../components/shell.tsx'
import { Button, buttonClass, cardClass, Fact, Facts, linkClass, Loading, PageTitle, Plain, Problem, StatusBadge, Time } from '../components/ui.tsx'
import { newDraft, VariableEditor, VariableTable } from '../components/variables.tsx'
import { getJson, pathOf, postJson } from '../lib/api.ts'
import type { ChangedInstance, UserTask } from '../lib/api-types.ts'
import { taskDrafts } from '../lib/drafts.ts'
import { ApiError } from '../lib/problems.ts'
import { useVariables } from '../lib/queries.ts'
import type { TaskSearch } from '../lib/search.ts'
import { taskStatuses } from '../lib/states.ts'
import { draftOf, encodeVariables, type Draft, type DraftError, type VariableView } from '../lib/variables.ts'

const gone = (error: unknown) => error instanceof ApiError && error.code === 'no-such-task'

const paneClass = `${cardClass} flex flex-col max-md:-m-4 max-md:min-h-dvh max-md:rounded-none max-md:shadow-none lg:sticky lg:top-4 lg:h-[calc(100dvh-2rem)] lg:overflow-hidden`

/** The place of the task beside the list. */
export const NoTask = () => <div className={`${paneClass} px-9 py-6`}><p className="text-ink-muted">Choose a task in the list. Its form opens here.</p></div>

export function TaskPage({ id, search }: { id: string; search: TaskSearch }) {
  const [done, setDone] = useState<ChangedInstance>()
  const query = useQuery({
    queryKey: ['task', id],
    queryFn: ({ signal }) => getJson<UserTask>(pathOf('user-tasks', id), signal),
    enabled: done === undefined,
  })
  const task = query.data
  const isGone = gone(query.error)
  useEffect(() => {
    if (isGone) taskDrafts.drop(id)
  }, [isGone, id])
  const back = <div className="lg:hidden"><Back to="/tasks" search={search}>Tasks</Back></div>
  if (done) return <div className={`${paneClass} gap-3 px-5 py-6 md:px-9`}><Done instance={done} search={search} back={back} /></div>
  // Also when the task was open a moment ago: then somebody else was faster.
  if (query.error && (!task || isGone)) {
    return (
      <div className={`${paneClass} gap-3 px-5 py-6 md:px-9`}>
        <PageTitle title="Task" above={back} />
        <Problem error={query.error} onRetry={isGone ? undefined : () => void query.refetch()} />
        <p><Link to="/tasks" search={search} className={linkClass}>Show the open tasks</Link></p>
      </div>
    )
  }
  if (!task) return <div className={paneClass}><Loading what="the task" /></div>
  return <Work task={task} search={search} back={back} onDone={setDone} />
}

const Details = ({ task }: { task: UserTask }) => (
  <Facts>
    <Fact label="Process"><Plain>{task.definition.key}</Plain>, version {task.definition.version}</Fact>
    <Fact label="Instance"><Link to="/operate/instances/$id" params={{ id: task.processInstanceId }} className={linkClass}>Open the instance</Link></Fact>
    <Fact label="Created"><Time value={task.createdAt} /></Fact>
    {task.assignee && <Fact label="Assignee"><Plain>{task.assignee}</Plain></Fact>}
    {task.candidateUsers.length > 0 && <Fact label="Candidates"><Plain>{task.candidateUsers.join(', ')}</Plain></Fact>}
    {task.candidateGroups.length > 0 && <Fact label="Groups"><Plain>{task.candidateGroups.join(', ')}</Plain></Fact>}
    {task.dueAt && <Fact label="Due"><Time value={task.dueAt} /></Fact>}
    {task.followUpAt && <Fact label="Follow up"><Time value={task.followUpAt} /></Fact>}
    {task.notSet.length > 0 && <Fact label="Not set"><>The model has no value for <Plain mono>{task.notSet.join(', ')}</Plain></></Fact>}
  </Facts>
)

function Work({ task, search, back, onDone }: { task: UserTask; search: TaskSearch; back: ReactNode; onDone: (instance: ChangedInstance) => void }) {
  const client = useQueryClient()
  const form = useRef<HTMLFormElement>(null)
  const variables = useVariables(task.processInstanceId)
  const [drafts, setDraftsHere] = useState(() => taskDrafts.of(task.id))
  // They are still here after a look at another task.
  const setDrafts = (next: Draft[]) => {
    taskDrafts.keep(task.id, next)
    setDraftsHere(next)
  }
  const [errors, setErrors] = useState(new Map<number, DraftError>())
  const complete = useMutation({
    mutationFn: (json: string) => postJson<ChangedInstance>(pathOf('user-tasks', task.id, '/complete'), `{"variables":${json}}`),
    onError: (error) => {
      if (gone(error)) taskDrafts.drop(task.id)
    },
    onSuccess: (instance) => {
      taskDrafts.drop(task.id)
      onDone(instance)
      // The list beside the form reads itself again, because this task is not in it any more.
      void client.invalidateQueries({ queryKey: ['list'] })
      void client.invalidateQueries({ queryKey: ['instance', task.processInstanceId], refetchType: 'none' })
      void client.resetQueries({ queryKey: ['variables', task.processInstanceId] })
    },
  })
  const focus = (selector: string) => requestAnimationFrame(() => form.current?.querySelector<HTMLElement>(selector)?.focus())
  const edit = (variable: VariableView) => {
    if (!drafts.some((d) => d.name === variable.name)) {
      const draft = draftOf(variable, newDraft().id)
      if (!draft) return
      setDrafts([...drafts, draft])
    }
    focus(`[aria-label="${CSS.escape(`Value of ${variable.name}`)}"]`)
  }
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (complete.isPending) return
    const result = encodeVariables(drafts)
    setErrors(result.ok ? new Map() : result.errors)
    if (result.ok) complete.mutate(result.json)
    else focus('[aria-invalid]')
  }
  return (
    <form ref={form} onSubmit={submit} className={paneClass}>
      <div className="grow space-y-6 px-4 py-5 text-reading md:px-9 lg:overflow-y-auto">
        <div className="-mx-2">
          <PageTitle title="Task" above={back} below={taskStatuses(task).map((status) => <StatusBadge key={status.label} status={status} plain />)}><Plain>{task.name || task.elementId}</Plain></PageTitle>
        </div>
        <Details task={task} />
        <section aria-labelledby="task-variables">
          <h2 id="task-variables" className="text-heading">Variables of the process</h2>
          <div className="-mx-4"><VariableTable pages={variables} onEdit={edit} /></div>
        </section>
        <section aria-labelledby="task-result" className="space-y-3">
          <h2 id="task-result" className="text-heading">Your result</h2>
          <VariableEditor drafts={drafts} onChange={setDrafts} errors={errors} empty="Change a variable above, or add a new one. You can also complete the task without a result." />
        </section>
      </div>
      <div className="space-y-2 rounded-b-lg border-t border-line bg-surface px-4 py-3.5 max-lg:sticky max-lg:bottom-0 md:pr-5 md:pl-9">
        {complete.error && <Problem error={complete.error} />}
        <div className="flex justify-end">
          {gone(complete.error)
            ? <Link to="/tasks" search={search} className={buttonClass()}>Show the open tasks</Link>
            : <Button type="submit" variant="primary" className="min-h-10.5! max-md:w-full" aria-disabled={complete.isPending}>{complete.isPending ? 'Completing…' : 'Complete task'}</Button>}
        </div>
      </div>
    </form>
  )
}

function Done({ instance, search, back }: { instance: ChangedInstance; search: TaskSearch; back: ReactNode }) {
  const next = instance.state === 'completed' ? 'The process has ended.'
    : instance.stuck ? 'The process cannot go on, because its paths do not come together. Open the instance to see why.'
      : 'The process goes on.'
  return (
    <>
      <PageTitle title="Task completed" above={back} />
      <p role="status">{next}</p>
      <p className="flex flex-wrap gap-4">
        <Link to="/tasks" search={search} className={linkClass}>Show the open tasks</Link>
        <Link to="/operate/instances/$id" params={{ id: instance.processInstanceId }} className={linkClass}>Open the instance</Link>
      </p>
    </>
  )
}
