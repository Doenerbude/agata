import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useRef, useState, type FormEvent } from 'react'
import { Button, Fact, Facts, linkClass, Loading, PageTitle, Plain, Problem, Section, StatusBadge, Time } from '../components/ui.tsx'
import { newDraft, VariableEditor, VariableTable } from '../components/variables.tsx'
import { getJson, pathOf, postJson } from '../lib/api.ts'
import type { ChangedInstance, UserTask } from '../lib/api-types.ts'
import { ApiError } from '../lib/problems.ts'
import { useVariables } from '../lib/queries.ts'
import { taskStatus } from '../lib/states.ts'
import { draftOf, encodeVariables, type Draft, type DraftError, type VariableView } from '../lib/variables.ts'

const gone = (error: unknown) => error instanceof ApiError && error.code === 'no-such-task'

export function TaskPage({ id }: { id: string }) {
  const [done, setDone] = useState<ChangedInstance>()
  const query = useQuery({
    queryKey: ['task', id],
    queryFn: ({ signal }) => getJson<UserTask>(pathOf('user-tasks', id), signal),
    enabled: done === undefined,
  })
  const task = query.data
  if (done) return <Done instance={done} />
  // Also when the task was open a moment ago: then somebody else was faster.
  if (query.error && (!task || gone(query.error))) {
    return (
      <>
        <PageTitle title="Task" />
        <Problem error={query.error} onRetry={gone(query.error) ? undefined : () => void query.refetch()} />
        <Link to="/tasks" className={linkClass}>Show the open tasks</Link>
      </>
    )
  }
  if (!task) return <Loading what="the task" />
  return (
    <>
      <PageTitle title="Task"><Plain>{task.name || task.elementId}</Plain></PageTitle>
      <Section title="Details">
        <div className="px-5 pt-2 pb-4"><Facts>
          <Fact label="State"><StatusBadge status={taskStatus(task)} /></Fact>
          <Fact label="Process"><Plain>{task.definition.key}</Plain></Fact>
          <Fact label="Instance"><Link to="/operate/instances/$id" params={{ id: task.processInstanceId }} className={linkClass}>Open the instance</Link></Fact>
          <Fact label="Created"><Time value={task.createdAt} /></Fact>
          {task.assignee && <Fact label="Assignee"><Plain>{task.assignee}</Plain></Fact>}
          {task.candidateUsers.length > 0 && <Fact label="Candidates"><Plain>{task.candidateUsers.join(', ')}</Plain></Fact>}
          {task.candidateGroups.length > 0 && <Fact label="Groups"><Plain>{task.candidateGroups.join(', ')}</Plain></Fact>}
          {task.dueAt && <Fact label="Due"><Time value={task.dueAt} /></Fact>}
          {task.followUpAt && <Fact label="Follow up"><Time value={task.followUpAt} /></Fact>}
          {task.notSet.length > 0 && <Fact label="Not set"><>The model has no value for <Plain mono>{task.notSet.join(', ')}</Plain></></Fact>}
        </Facts></div>
      </Section>
      <Work task={task} onDone={setDone} />
    </>
  )
}

function Work({ task, onDone }: { task: UserTask; onDone: (instance: ChangedInstance) => void }) {
  const client = useQueryClient()
  const form = useRef<HTMLFormElement>(null)
  const variables = useVariables(task.processInstanceId)
  const [drafts, setDrafts] = useState<Draft[]>([])
  const [errors, setErrors] = useState(new Map<number, DraftError>())
  const complete = useMutation({
    mutationFn: (json: string) => postJson<ChangedInstance>(pathOf('user-tasks', task.id, '/complete'), `{"variables":${json}}`),
    onSuccess: (instance) => {
      onDone(instance)
      void client.invalidateQueries({ queryKey: ['list'], refetchType: 'none' })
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
    <>
      <Section title="Variables of the process"><VariableTable pages={variables} onEdit={edit} /></Section>
      <Section title="Your result">
        <form ref={form} onSubmit={submit} className="space-y-4 p-4">
          <VariableEditor drafts={drafts} onChange={setDrafts} errors={errors} empty="Change a variable above, or add a new one. You can also complete the task without a result." />
          {complete.error && <Problem error={complete.error} />}
          {gone(complete.error)
            ? <Link to="/tasks" className={linkClass}>Show the open tasks</Link>
            : <Button type="submit" variant="primary" aria-disabled={complete.isPending}>{complete.isPending ? 'Completing…' : 'Complete task'}</Button>}
        </form>
      </Section>
    </>
  )
}

function Done({ instance }: { instance: ChangedInstance }) {
  const next = instance.state === 'completed' ? 'The process has ended.'
    : instance.stuck ? 'The process cannot go on, because its paths do not come together. Open the instance to see why.'
      : 'The process goes on.'
  return (
    <>
      <PageTitle title="Task completed" />
      <p role="status">{next}</p>
      <p className="flex flex-wrap gap-4">
        <Link to="/tasks" className={linkClass}>Show the open tasks</Link>
        <Link to="/operate/instances/$id" params={{ id: instance.processInstanceId }} className={linkClass}>Open the instance</Link>
      </p>
    </>
  )
}
