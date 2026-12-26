import { Link, useNavigate } from '@tanstack/react-router'
import { useState, type FormEvent } from 'react'
import { List } from '../components/list.tsx'
import { Button, inputClass, PageTitle, Section, Short, StatusBadge, Time } from '../components/ui.tsx'
import type { UserTask } from '../lib/api-types.ts'
import { useList } from '../lib/queries.ts'
import { taskQuery, taskSearch, type TaskSearch } from '../lib/search.ts'
import { taskStatus } from '../lib/states.ts'

export function TasksPage({ search }: { search: TaskSearch }) {
  const pages = useList<UserTask>('user-tasks', taskQuery(search))
  const filtered = Object.keys(search).length > 0
  return (
    <>
      <PageTitle title="Tasks" />
      <Filters search={search} />
      <Section title={filtered ? 'Matching tasks' : 'Open tasks'} actions={<Button onClick={pages.refresh}>Refresh</Button>}>
        <List
          label="Tasks"
          pages={pages}
          linkTitle="Task"
          link={(t, props) => <Link to="/tasks/$id" params={{ id: t.id }} title={t.name || t.elementId} {...props}><bdi>{t.name || t.elementId}</bdi></Link>}
          columns={[
            { title: 'State', width: 'w-32', cell: (t) => <StatusBadge status={taskStatus(t)} /> },
            { title: 'Assignee', wide: true, cell: (t) => (t.assignee ? <Short>{t.assignee}</Short> : '–') },
            { title: 'Process', wide: true, cell: (t) => <Short>{t.definition.key}</Short> },
            { title: 'Due', wide: true, width: 'w-44', cell: (t) => (t.dueAt ? <Time value={t.dueAt} /> : '–') },
            { title: 'Created', wide: true, width: 'w-44', cell: (t) => <Time value={t.createdAt} /> },
          ]}
          empty={filtered
            ? <>No open task matches this filter. <Link to="/tasks" className="text-action hover:underline">Show all tasks</Link>.</>
            : 'Nobody has to do anything right now. A task appears here when a process reaches a user task.'}
        />
      </Section>
    </>
  )
}

const whoOf = (search: TaskSearch) => (search.assignee ? 'assignee' : search.unassigned ? 'unassigned' : '')

function Filters({ search }: { search: TaskSearch }) {
  const navigate = useNavigate()
  const [who, setWho] = useState(whoOf(search))
  const [assignee, setAssignee] = useState(search.assignee ?? '')
  // The back button changes the URL, and then the form follows. A new form would lose the focus.
  const url = JSON.stringify(search)
  const [shown, setShown] = useState(url)
  if (url !== shown) {
    setShown(url)
    setWho(whoOf(search))
    setAssignee(search.assignee ?? '')
  }
  const submit = (event: FormEvent) => {
    event.preventDefault()
    void navigate({ to: '/tasks', search: taskSearch(who === 'assignee' ? { assignee } : who === 'unassigned' ? { unassigned: 'true' } : {}) })
  }
  return (
    <form role="search" onSubmit={submit} className="flex flex-wrap items-end gap-3">
      <label className="space-y-1">
        <span className="block text-label">Show</span>
        <select className={inputClass} value={who} onChange={(e) => setWho(e.target.value)}>
          <option value="">All tasks</option>
          <option value="unassigned">Without assignee and candidates</option>
          <option value="assignee">Assigned to</option>
        </select>
      </label>
      {who === 'assignee' && (
        <label className="grow space-y-1 sm:max-w-80">
          <span className="block text-label">Assignee</span>
          <input required dir="auto" className={inputClass} value={assignee} onChange={(e) => setAssignee(e.target.value)} />
        </label>
      )}
      <Button type="submit">Apply filter</Button>
      {search.instance && <p className="basis-full text-ink-muted">Only tasks of one process instance. <Link to="/tasks" className="text-action hover:underline">Show all tasks</Link>.</p>}
    </form>
  )
}
