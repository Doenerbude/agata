import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { Fragment, useRef, useState, type FormEvent } from 'react'
import { Diagram } from '../components/diagram.tsx'
import { InstanceList, InstancePreview, NothingChosen } from '../components/instances.tsx'
import { Back } from '../components/shell.tsx'
import { Button, buttonClass, cardClass, inputClass, linkClass, Loading, Page, PageTitle, Pills, Plain, Problem, Refresh, Time } from '../components/ui.tsx'
import { useRetry } from '../components/use-retry.tsx'
import { useSecondView, useSelection } from '../components/use-selection.ts'
import { VariableEditor } from '../components/variables.tsx'
import { DetailsCard, DetailsTitle, Workspace } from '../components/workspace.tsx'
import { getJson, pathOf, postJson } from '../lib/api.ts'
import type { InstanceItem, ProcessDefinition, ProcessDefinitionDetails, StartedInstance } from '../lib/api-types.ts'
import { useList } from '../lib/queries.ts'
import { instanceQuery, processSearch, type InstanceSearch, type Show } from '../lib/search.ts'
import { encodeVariables, type Draft, type DraftError } from '../lib/variables.ts'

const back = <Back to="/operate/processes">All processes</Back>
const states: [Show | '', string][] = [['', 'All'], ['active', 'Active'], ['completed', 'Completed'], ['canceled', 'Canceled']]

/** One version of a process with its instances, and the form that starts one. */
export function ProcessPage({ id, search }: { id: string; search: Pick<InstanceSearch, 'show'> }) {
  const query = useQuery({ queryKey: ['definition', id], queryFn: ({ signal }) => getJson<ProcessDefinitionDetails>(pathOf('process-definitions', id), signal) })
  if (query.data) return <Version definition={query.data} error={query.error} search={search} />
  return <Page>{query.error ? <><PageTitle title="Process" above={back} /><Problem error={query.error} onRetry={() => void query.refetch()} /></> : <Loading what="the process" />}</Page>
}

function Version({ definition, error, search }: { definition: ProcessDefinitionDetails; error: unknown; search: Pick<InstanceSearch, 'show'> }) {
  const { id } = definition
  const navigate = useNavigate()
  const pages = useList<InstanceItem>('process-instances', instanceQuery({ ...search, definition: id }))
  const selection = useSelection(pages.name, pages.items)
  const start = useSecondView(selection)
  const retry = useRetry(selection.uncover)
  return (
    <Workspace
      header={
        <PageTitle title="Process" above={back}
          below={<>
            <span>Version {definition.version}{definition.versionTag && <>, <Plain>{definition.versionTag}</Plain></>}</span>
            {definition.name && <Plain mono>{definition.key}</Plain>}
            <span>Deployed <Time value={definition.createdAt} /></span>
            {definition.messages && definition.messages.length > 0 && <Messages definition={definition} />}
            {definition.nextStartAt && <span>Next start by its timer <Time value={definition.nextStartAt} /></span>}
          </>}
          actions={<>
            <a href={`/api/v1${pathOf('process-definitions', id, '/xml')}`} download className={buttonClass('ghost')}>Download the BPMN file</a>
            {definition.startable && <Button icon="start" aria-expanded={start.isShown} onClick={start.show}>Start instance</Button>}
          </>}>
          <Plain>{definition.name || definition.key}</Plain>
        </PageTitle>
      }
      aside={
        <>
        <DetailsCard label={start.isShown ? 'Start an instance' : 'Chosen instance'} open={start.isShown || selection.isPicked} onClose={start.close} asPage>
          {start.wasShown && (
            <div hidden={!start.isShown} className="space-y-4 px-5.5 py-5">
              <DetailsTitle onClose={start.close}>Start an instance</DetailsTitle>
              <Start definition={definition} />
            </div>
          )}
          {!start.isShown && (selection.item
            ? <InstancePreview key={selection.item.id} id={selection.item.id} onRetry={retry.open} />
            : <NothingChosen>An instance that you choose in the list is shown here.</NothingChosen>)}
        </DetailsCard>
          {retry.dialog}
        </>
      }
    >
      {error != null && <Problem error={error} />}
      {!definition.startable && <p className="rounded-md bg-sunk px-3.5 py-2.5"><strong className="font-semibold">This server cannot start this version.</strong> A newer version of Agata may have stored it, or it belongs to a tenant. Deploy the model again, or update the server.</p>}
      {definition.removedStarts > 0 && (
        <p className="rounded-md bg-sunk px-3.5 py-2.5">
          <strong className="font-semibold">Not every start by the timer has worked.</strong> {definition.removedStarts.toLocaleString('en')} {definition.removedStarts === 1 ? 'start that did not work was' : 'starts that did not work were'} removed. The latest failed ones stay under <Link to="/operate/problems" className={linkClass}>Problems</Link> until a later version is deployed.
        </p>
      )}
      {retry.message}
      <Diagram definition={definition} />
      <section aria-label="Instances of this version" className={cardClass}>
        <div className="flex flex-wrap items-center justify-between gap-2 px-3.5 pt-3 pb-2">
          <Pills label="State" options={states} value={search.show ?? ''} onChoose={(show) => void navigate({ to: '/operate/processes/$id', params: { id }, search: processSearch({ show }) })} />
          <Refresh onClick={pages.refresh} />
        </div>
        <InstanceList ofOneProcess pages={pages} selection={start.selection}
          empty={search.show ? 'No instance of this version has this state.' : `No instance of this version has run yet.${definition.startable ? ' Start one.' : ''}`} />
      </section>
    </Workspace>
  )
}

/** What its elements wait for. The numbers are for all processes, because a name can be used in several. */
function Messages({ definition: { messages, moreMessages } }: { definition: Pick<ProcessDefinitionDetails, 'messages' | 'moreMessages'> }) {
  return (
    <span>
      Messages, and how many wait for them in all processes:{' '}
      {messages?.map(({ name, waiting, moreWaiting }, index) => (
        <Fragment key={name}>{index > 0 && ', '}<Plain mono>{name}</Plain> ({moreWaiting && 'more than '}{waiting.toLocaleString('en')})</Fragment>
      ))}
      {moreMessages && ' and others'}
    </span>
  )
}

function Start({ definition }: { definition: ProcessDefinition }) {
  const client = useQueryClient()
  const navigate = useNavigate()
  const form = useRef<HTMLFormElement>(null)
  const [businessKey, setBusinessKey] = useState('')
  const [drafts, setDrafts] = useState<Draft[]>([])
  const [errors, setErrors] = useState(new Map<number, DraftError>())
  const start = useMutation({
    mutationFn: (variables: string) => {
      const key = businessKey === '' ? '' : `"businessKey":${JSON.stringify(businessKey)},`
      return postJson<StartedInstance>('/process-instances', `{"definitionId":${JSON.stringify(definition.id)},${key}"variables":${variables}}`)
    },
    onSuccess: ({ id }) => {
      void client.invalidateQueries({ queryKey: ['list'], refetchType: 'none' })
      void navigate({ to: '/operate/instances/$id', params: { id } })
    },
  })
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (start.isPending) return
    const variables = encodeVariables(drafts)
    setErrors(variables.ok ? new Map() : variables.errors)
    if (variables.ok) start.mutate(variables.json)
    else requestAnimationFrame(() => form.current?.querySelector<HTMLElement>('[aria-invalid]')?.focus())
  }
  return (
    <form ref={form} onSubmit={submit} className="space-y-4">
      <label className="block space-y-1">
        <span className="text-label">Business key (optional)</span>
        <input dir="auto" className={inputClass} value={businessKey} onChange={(e) => setBusinessKey(e.target.value)} />
        <span className="block text-small text-ink-muted">A name from your application, such as the number of an order</span>
      </label>
      <fieldset className="space-y-2">
        <legend className="text-label">Variables</legend>
        <VariableEditor drafts={drafts} onChange={setDrafts} errors={errors} empty="The instance starts without variables." />
      </fieldset>
      {start.error && <Problem error={start.error} />}
      <Button type="submit" variant="primary" icon="start" className="min-h-10.5! w-full" aria-disabled={start.isPending}>{start.isPending ? 'Starting…' : 'Start instance'}</Button>
    </form>
  )
}
