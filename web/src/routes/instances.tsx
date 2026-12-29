import { Link, useNavigate } from '@tanstack/react-router'
import { useState, type FormEvent } from 'react'
import { List } from '../components/list.tsx'
import { OperatePages } from '../components/shell.tsx'
import { Button, inputClass, PageTitle, Section, Short, StatusBadge, Time } from '../components/ui.tsx'
import type { InstanceItem } from '../lib/api-types.ts'
import { useList } from '../lib/queries.ts'
import { instanceQuery, instanceSearch, standsAlone, type InstanceSearch, type Show } from '../lib/search.ts'
import { instanceStatus } from '../lib/states.ts'

export function InstancesPage({ search }: { search: InstanceSearch }) {
  const pages = useList<InstanceItem>('process-instances', instanceQuery(search))
  const filtered = Object.keys(search).length > 0
  return (
    <>
      <PageTitle title="Instances" above={<OperatePages />} />
      <Filters search={search} />
      <Section title={filtered ? 'Matching instances' : 'All instances'} actions={<Button onClick={pages.refresh}>Refresh</Button>}>
        <List
          label="Instances"
          pages={pages}
          linkTitle="Instance"
          link={(i, props) => <Link to="/operate/instances/$id" params={{ id: i.id }} title={i.businessKey || i.id} {...props}><bdi>{i.businessKey || i.id}</bdi></Link>}
          columns={[
            { title: 'State', width: 'w-32', cell: (i) => <StatusBadge status={instanceStatus(i, search.show === 'failed')} /> },
            { title: 'Process', wide: true, cell: (i) => <Short>{`${i.definition.key}, version ${i.definition.version}`}</Short> },
            { title: 'Started', wide: true, width: 'w-44', cell: (i) => <Time value={i.startedAt} /> },
            { title: 'Ended', wide: true, width: 'w-44', cell: (i) => (i.endedAt ? <Time value={i.endedAt} /> : '–') },
          ]}
          empty={filtered
            ? <>No instance matches these filters. <Link to="/operate/instances" className="text-action hover:underline">Remove the filters</Link>.</>
            : <>No process has run yet. <Link to="/operate/processes" className="text-action hover:underline">Choose a process</Link> and start it.</>}
        />
      </Section>
    </>
  )
}

const fields = { process: 'Process key', businessKey: 'Business key', definition: 'ID of a version' } as const

const fieldOf = (search: InstanceSearch): keyof typeof fields => (search.definition ? 'definition' : search.businessKey ? 'businessKey' : 'process')

function Filters({ search }: { search: InstanceSearch }) {
  const navigate = useNavigate()
  const [show, setShow] = useState<Show | ''>(search.show ?? '')
  const [field, setField] = useState(fieldOf(search))
  const [value, setValue] = useState(search[field] ?? '')
  // The back button changes the URL, and then the form follows. A new form would lose the focus.
  const url = JSON.stringify(search)
  const [shown, setShown] = useState(url)
  if (url !== shown) {
    setShown(url)
    setShow(search.show ?? '')
    setField(fieldOf(search))
    setValue(search[fieldOf(search)] ?? '')
  }
  const alone = standsAlone(show || undefined)
  const noId = field === 'definition' && value !== '' && instanceSearch({ definition: value.trim() }).definition === undefined && !alone
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (!noId) void navigate({ to: '/operate/instances', search: instanceSearch({ show, [field]: field === 'businessKey' ? value : value.trim() }) })
  }
  return (
    <form role="search" onSubmit={submit} className="flex flex-wrap items-end gap-3">
      <label className="space-y-1">
        <span className="block text-label">State</span>
        <select className={inputClass} value={show} onChange={(e) => setShow(e.target.value as Show | '')}>
          <option value="">All</option>
          <option value="active">Active</option>
          <option value="failed">Failed</option>
          <option value="stuck">Stuck</option>
          <option value="completed">Completed</option>
          <option value="canceled">Canceled</option>
        </select>
      </label>
      <label className="space-y-1">
        <span className="block text-label">Find by</span>
        <select className={inputClass} disabled={alone} value={field} onChange={(e) => setField(e.target.value as keyof typeof fields)}>
          {Object.entries(fields).map(([name, title]) => <option key={name} value={name}>{title}</option>)}
        </select>
      </label>
      <label className="min-w-40 grow space-y-1 sm:max-w-80">
        <span className="block text-label">{fields[field]}</span>
        <input dir="auto" spellCheck={false} className={inputClass} disabled={alone} value={alone ? '' : value} aria-invalid={noId || undefined} onChange={(e) => setValue(e.target.value)} />
      </label>
      <Button type="submit">Apply filters</Button>
      {alone && <p className="basis-full text-small text-ink-muted">Failed and stuck instances can only be listed together, not by key.</p>}
      {noId && <p className="basis-full text-danger">This is not an ID. Copy it from the address of the page of the process.</p>}
    </form>
  )
}
