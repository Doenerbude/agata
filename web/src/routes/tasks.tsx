import { Link, useNavigate } from '@tanstack/react-router'
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react'
import { More } from '../components/list.tsx'
import { Button, IconButton, inputClass, linkClass, Loading, PageTitle, Pills, Plain, Problem, Short, StatusBadge, Time } from '../components/ui.tsx'
import { useRows } from '../components/use-rows.ts'
import type { UserTask } from '../lib/api-types.ts'
import { useList } from '../lib/queries.ts'
import { taskQuery, taskSearch, type TaskSearch } from '../lib/search.ts'
import { taskStatuses } from '../lib/states.ts'

interface Props {
  search: TaskSearch
  /** The task beside the list. In a narrow window it takes the place of the list. */
  open?: string
  children: ReactNode
}

export function TasksPage({ search, open, children }: Props) {
  const pages = useList<UserTask>('user-tasks', taskQuery(search))
  const rows = useRows(pages.items.map((task) => task.id))
  const filtered = Object.keys(search).length > 0
  const last = useRef(open)
  useEffect(() => {
    // Back from a task to the list: go on where it was opened.
    if (last.current !== undefined && open === undefined) document.querySelector<HTMLElement>(`[data-row="${CSS.escape(last.current)}"]`)?.focus()
    last.current = open
  }, [open])
  const refresh = <IconButton label="Refresh" icon="retry" onClick={pages.refresh} />
  return (
    <div className="grid grid-cols-[minmax(0,1fr)] gap-4 p-4 lg:grid-cols-[minmax(17rem,380px)_minmax(0,1fr)]">
      <div className={open === undefined ? '' : 'max-lg:hidden'}>
        {open === undefined
          ? <PageTitle title="Tasks" below={filtered ? 'Open tasks that match the filter.' : 'All open tasks, the newest first.'} actions={refresh} />
          // The open task has the heading of the page.
          : <div className="flex justify-between gap-2 px-2"><h2 className="text-title tracking-[-0.01em]">Tasks</h2>{refresh}</div>}
        <Filters search={search} open={open} />
        {pages.loaded ? (
          <>
            {pages.items.length === 0 && !pages.more && (
              <p className="px-3.5 py-4 text-ink-muted">
                {filtered
                  ? <>No open task matches this filter. <Link to="/tasks" className={linkClass}>Show all tasks</Link>.</>
                  : 'Nobody has to do anything right now. A task appears here when a process reaches a user task.'}
              </p>
            )}
            <ul aria-label="Open tasks" {...rows.list} className="space-y-0.5">
              {pages.items.map((task) => <li key={task.id}><Row task={task} search={search} props={rows.row(task.id)} /></li>)}
            </ul>
            <More pages={pages} />
          </>
        ) : pages.error ? <Problem error={pages.error} onRetry={pages.refresh} /> : <Loading what="tasks" />}
      </div>
      <div className={`min-w-0 ${open === undefined ? 'max-lg:hidden' : ''}`}>{children}</div>
    </div>
  )
}

const Row = ({ task, search, props }: { task: UserTask; search: TaskSearch; props: ReturnType<ReturnType<typeof useRows>['row']> }) => (
  <Link to="/tasks/$id" params={{ id: task.id }} search={search} {...props}
    className="group block space-y-0.5 rounded-md px-3.5 py-2.75 hover:bg-hover focus-visible:-outline-offset-2 aria-[current]:bg-selection aria-[current]:text-on-selection aria-[current]:[--icon-cut:var(--selection)]">
    <span className="block text-[15px] leading-[22px] font-semibold"><Short>{task.name || task.elementId}</Short></span>
    <span className="block text-small text-ink-muted group-aria-[current]:text-on-selection"><Short>{`${task.definition.key}, version ${task.definition.version}`}</Short></span>
    <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
      {taskStatuses(task).map((status) => <StatusBadge key={status.label} status={status} plain />)}
      <span className="text-small text-ink-muted group-aria-[current]:text-on-selection">
        {task.assignee && <Plain>{task.assignee}</Plain>}{task.assignee && task.dueAt && ', '}{task.dueAt && <>due <Time value={task.dueAt} /></>}
        {!task.assignee && !task.dueAt && 'No due date'}
      </span>
    </span>
  </Link>
)

type Who = '' | 'unassigned' | 'assignee' | 'instance'
const whoOf = (search: TaskSearch): Who => (search.instance ? 'instance' : search.assignee ? 'assignee' : search.unassigned ? 'unassigned' : '')
const choices: [Who, string][] = [['', 'All'], ['unassigned', 'No assignee or candidates'], ['assignee', 'Assigned to…']]

function Filters({ search, open }: { search: TaskSearch; open: string | undefined }) {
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
  // An open task stays open, with what is typed in its form.
  const go = (raw: Record<string, unknown>) => {
    const next = taskSearch(raw)
    void (open === undefined ? navigate({ to: '/tasks', search: next }) : navigate({ to: '/tasks/$id', params: { id: open }, search: next }))
  }
  const choose = (next: Who) => {
    setWho(next)
    if (next !== 'assignee') go(next === 'unassigned' ? { unassigned: 'true' } : {})
  }
  const submit = (event: FormEvent) => {
    event.preventDefault()
    go({ assignee })
  }
  return (
    <div className="space-y-2 py-2.5">
      <Pills label="Show" options={choices} value={who} onChoose={choose} />
      {who === 'assignee' && (
        <form role="search" onSubmit={submit} className="flex flex-wrap items-end gap-2 px-2">
          <label className="min-w-40 grow space-y-1">
            <span className="block text-label">Assignee</span>
            <input required dir="auto" className={inputClass} value={assignee} onChange={(e) => setAssignee(e.target.value)} />
          </label>
          <Button type="submit">Apply filter</Button>
        </form>
      )}
      {search.instance && <p className="px-2 text-ink-muted">Only tasks of one process instance. <Link to="/tasks" className={linkClass}>Show all tasks</Link>.</p>}
    </div>
  )
}
