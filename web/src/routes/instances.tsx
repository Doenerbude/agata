import { Link, useNavigate } from '@tanstack/react-router'
import { useState, type FormEvent } from 'react'
import { InstanceList, InstancePreview, NothingChosen } from '../components/instances.tsx'
import { OperatePages } from '../components/shell.tsx'
import { Button, cardClass, inputClass, linkClass, PageTitle, Pills, Refresh } from '../components/ui.tsx'
import { useRetry } from '../components/use-retry.tsx'
import { useSelection } from '../components/use-selection.ts'
import { DetailsCard, Workspace } from '../components/workspace.tsx'
import type { InstanceItem } from '../lib/api-types.ts'
import { useList } from '../lib/queries.ts'
import { instanceQuery, instanceSearch, standsAlone, type InstanceSearch, type Show } from '../lib/search.ts'

export function InstancesPage({ search }: { search: InstanceSearch }) {
  const pages = useList<InstanceItem>('process-instances', instanceQuery(search))
  const selection = useSelection(pages.name, pages.items)
  const retry = useRetry(selection.uncover)
  const filtered = Object.keys(search).length > 0
  return (
    <Workspace
      header={<PageTitle title="Instances" above={<OperatePages />} below="Every run of a process, the newest first." actions={<Refresh onClick={pages.refresh} />} />}
      aside={<>
        <DetailsCard label="Chosen instance" open={selection.isPicked} onClose={selection.close}>
          {selection.item ? <InstancePreview key={selection.item.id} id={selection.item.id} onRetry={retry.open} /> : <NothingChosen>An instance that you choose in the list is shown here.</NothingChosen>}
        </DetailsCard>
        {retry.dialog}
      </>}
    >
      {retry.message}
      <section aria-label={filtered ? 'Matching instances' : 'All instances'} className={cardClass}>
        <Filters search={search} />
        <InstanceList pages={pages} selection={selection} failed={search.show === 'failed'}
          empty={filtered
            ? <>No instance matches these filters. <Link to="/operate/instances" className={linkClass}>Remove the filters</Link>.</>
            : <>No process has run yet. <Link to="/operate/processes" className={linkClass}>Choose a process</Link> and start it.</>} />
      </section>
    </Workspace>
  )
}

const states: [Show | '', string][] = [['', 'All'], ['active', 'Active'], ['failed', 'Failed'], ['stuck', 'Stuck'], ['completed', 'Completed'], ['canceled', 'Canceled']]

const fields = { process: 'Process key', businessKey: 'Business key', definition: 'ID of a version' } as const

const fieldOf = (search: InstanceSearch): keyof typeof fields => (search.definition ? 'definition' : search.businessKey ? 'businessKey' : 'process')

function Filters({ search }: { search: InstanceSearch }) {
  const navigate = useNavigate()
  const [field, setField] = useState(fieldOf(search))
  const [value, setValue] = useState(search[field] ?? '')
  // The back button changes the URL, and then the form follows. A new form would lose the focus.
  // Only the state does not touch it, so that a text that is not applied yet stays.
  const url = JSON.stringify({ ...search, show: undefined })
  const [shown, setShown] = useState(url)
  if (url !== shown) {
    setShown(url)
    setField(fieldOf(search))
    setValue(search[fieldOf(search)] ?? '')
  }
  const alone = standsAlone(search.show)
  const noId = field === 'definition' && value !== '' && instanceSearch({ definition: value.trim() }).definition === undefined && !alone
  const go = (next: Record<string, unknown>) => void navigate({ to: '/operate/instances', search: instanceSearch(next) })
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (!noId) go({ show: search.show, [field]: field === 'businessKey' ? value : value.trim() })
  }
  return (
    <form role="search" onSubmit={submit} className="space-y-2 px-3.5 pt-3 pb-2">
      <Pills label="State" options={states} value={search.show ?? ''} onChoose={(show) => go({ ...search, show })} />
      <div className="flex flex-wrap items-end gap-2 px-1.5">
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
        <Button type="submit" disabled={alone}>Apply filters</Button>
      </div>
      {alone && <p className="px-1.5 text-small text-ink-muted">Failed and stuck instances can only be listed together, not by key.</p>}
      {noId && <p className="px-1.5 text-danger">This is not an ID. Copy it from the address of the page of the process.</p>}
    </form>
  )
}
