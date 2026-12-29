import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { useRef, useState, type FormEvent } from 'react'
import { Diagram } from '../components/diagram.tsx'
import { Button, Fact, Facts, inputClass, linkClass, Loading, PageTitle, Plain, Problem, Section, Time } from '../components/ui.tsx'
import { VariableEditor } from '../components/variables.tsx'
import { getJson, pathOf, postJson } from '../lib/api.ts'
import type { ProcessDefinition, StartedInstance } from '../lib/api-types.ts'
import { encodeVariables, type Draft, type DraftError } from '../lib/variables.ts'

/** One version of a process, and the form that starts it. */
export function ProcessPage({ id }: { id: string }) {
  const query = useQuery({ queryKey: ['definition', id], queryFn: ({ signal }) => getJson<ProcessDefinition>(pathOf('process-definitions', id), signal) })
  if (query.error && !query.data) return <><PageTitle title="Process" /><Problem error={query.error} onRetry={() => void query.refetch()} /></>
  if (!query.data) return <Loading what="the process" />
  const definition = query.data
  return (
    <>
      <PageTitle title="Process"><Plain>{definition.name || definition.key}</Plain></PageTitle>
      {query.error && <Problem error={query.error} />}
      <Section title="Details">
        <div className="px-5 pt-2 pb-4"><Facts>
          <Fact label="Key"><Plain mono>{definition.key}</Plain></Fact>
          <Fact label="Version">{definition.version}</Fact>
          {definition.versionTag && <Fact label="Version tag"><Plain>{definition.versionTag}</Plain></Fact>}
          <Fact label="Deployed"><Time value={definition.createdAt} /></Fact>
          <Fact label="Instances"><Link to="/operate/instances" search={{ definition: id }} className={linkClass}>Show the instances of this version</Link></Fact>
          <Fact label="Model"><a href={`/api/v1${pathOf('process-definitions', id, '/xml')}`} download className={linkClass}>Download the BPMN file</a></Fact>
        </Facts></div>
      </Section>
      <Diagram definition={definition} />
      <Section title="Start an instance">
        {definition.startable ? <Start definition={definition} /> : (
          <p className="p-4">This server cannot start this version. A newer version of Agata may have stored it, or it belongs to a tenant. Deploy the model again, or update the server.</p>
        )}
      </Section>
    </>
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
    <form ref={form} onSubmit={submit} className="space-y-4 p-4">
      <label className="block max-w-md space-y-1">
        <span className="text-label">Business key (optional)</span>
        <input dir="auto" className={inputClass} value={businessKey} onChange={(e) => setBusinessKey(e.target.value)} />
        <span className="block text-small text-ink-muted">A name from your application, such as the number of an order</span>
      </label>
      <fieldset className="space-y-2">
        <legend className="text-label">Variables</legend>
        <VariableEditor drafts={drafts} onChange={setDrafts} errors={errors} empty="The instance starts without variables." />
      </fieldset>
      {start.error && <Problem error={start.error} />}
      <Button type="submit" variant="primary" aria-disabled={start.isPending}>{start.isPending ? 'Starting…' : 'Start instance'}</Button>
    </form>
  )
}
