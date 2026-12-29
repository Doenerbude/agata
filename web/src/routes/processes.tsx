import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useRef, useState, type FormEvent } from 'react'
import { Icon } from '../components/icons.tsx'
import { NothingChosen } from '../components/instances.tsx'
import { List } from '../components/list.tsx'
import { OperatePages } from '../components/shell.tsx'
import { Button, buttonClass, cardClass, Fact, Facts, linkClass, PageTitle, Plain, Problem, Short, Time } from '../components/ui.tsx'
import { useSecondView, useSelection } from '../components/use-selection.ts'
import { DetailsCard, DetailsTitle, Workspace } from '../components/workspace.tsx'
import { postJson } from '../lib/api.ts'
import type { Deployment, DeploymentRequest, ModelDiagnostic, ProcessDefinition } from '../lib/api-types.ts'
import { allReported, byFile, decodeModel, placeOf } from '../lib/models.ts'
import { ApiError } from '../lib/problems.ts'
import { useList } from '../lib/queries.ts'

export function ProcessesPage() {
  const pages = useList<ProcessDefinition>('process-definitions', new URLSearchParams({ latest: 'true' }))
  const selection = useSelection(pages.items)
  const deploy = useSecondView(selection)
  return (
    <Workspace
      header={
        <PageTitle title="Processes" above={<OperatePages />} below="The latest version of each process."
          actions={<>
            <Button variant="ghost" icon="retry" onClick={pages.refresh}>Refresh</Button>
            <Button icon="upload" aria-expanded={deploy.isShown} onClick={deploy.show}>Deploy models</Button>
          </>} />
      }
      aside={
        <DetailsCard label={deploy.isShown ? 'Deploy models' : 'Chosen process'} open={deploy.isShown || selection.isPicked} onClose={deploy.close}>
          {deploy.wasShown && (
            <div hidden={!deploy.isShown} className="space-y-4 px-5.5 py-5">
              <DetailsTitle onClose={deploy.close}>Deploy models</DetailsTitle>
              <Deploy />
            </div>
          )}
          {!deploy.isShown && (selection.item ? <ProcessPreview definition={selection.item} /> : <NothingChosen>A process that you choose in the list is shown here.</NothingChosen>)}
        </DetailsCard>
      }
    >
      <section aria-label="Latest versions" className={`${cardClass} pt-2`}>
        <List
          label="Processes"
          pages={pages}
          selection={deploy.selection}
          linkTitle="Process"
          link={(d, props) => <Link to="/operate/processes/$id" params={{ id: d.id }} title={d.name || d.key} {...props}><bdi>{d.name || d.key}</bdi></Link>}
          columns={[
            { title: 'Key', wide: true, cell: (d) => <Short mono>{d.key}</Short> },
            { title: 'Version', width: 'w-20', cell: (d) => <span className="tabular">{d.version}</span> },
            { title: 'Deployed', wide: true, width: 'w-42', cell: (d) => <Time value={d.createdAt} /> },
          ]}
          empty="No process is deployed yet. Choose “Deploy models” and a BPMN file."
        />
      </section>
    </Workspace>
  )
}

/** The list has everything that is shown here, so nothing is read. */
const ProcessPreview = ({ definition }: { definition: ProcessDefinition }) => (
  <div className="px-5.5 py-5">
    <p className="pr-8 text-label text-ink-muted">Version {definition.version}{definition.versionTag && <>, <Plain>{definition.versionTag}</Plain></>}</p>
    <h2 className="mt-2 text-[19px] leading-[26px] font-[650] tracking-[-0.005em]"><Plain>{definition.name || definition.key}</Plain></h2>
    {!definition.startable && <p className="mt-1.5">This server cannot start this version. The page of the process says what to do.</p>}
    <div className="mt-4.5 grid"><Link to="/operate/processes/$id" params={{ id: definition.id }} className={`${buttonClass('primary')} min-h-10.5`}><Icon name="open" />Open process</Link></div>
    <div className="mt-5">
      <Facts>
        <Fact label="Key"><Plain mono>{definition.key}</Plain></Fact>
        <Fact label="Deployed"><Time value={definition.createdAt} /></Fact>
        <Fact label="Version ID"><Plain mono>{definition.id}</Plain></Fact>
      </Facts>
    </div>
  </div>
)

/** A mistake in the chosen files that the server does not have to see. */
class FileError extends Error {}

const largest = 16 * 1024 * 1024

async function readFiles(files: File[]): Promise<DeploymentRequest['files']> {
  if (files.length > 100) throw new FileError('A deployment has at most 100 files. Choose fewer files.')
  if (files.reduce((sum, file) => sum + file.size, 0) > largest) throw new FileError('These files have more than 16 MiB together. Deploy them in smaller groups.')
  const result: DeploymentRequest['files'] = []
  for (const file of files) {
    let bytes: ArrayBuffer
    try {
      bytes = await file.arrayBuffer()
    } catch {
      throw new FileError(`${file.name} has changed or moved since you chose it. Choose the files again.`)
    }
    const content = decodeModel(new Uint8Array(bytes))
    if (content === undefined) throw new FileError(`${file.name} is not a text in UTF-8. Save it as UTF-8, then choose it again.`)
    result.push({ name: file.name, content })
  }
  return result
}

const count = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`

function Deploy() {
  const client = useQueryClient()
  const input = useRef<HTMLInputElement>(null)
  const [files, setFiles] = useState<File[]>([])
  const names = files.map((file) => file.name)
  const deploy = useMutation({
    mutationFn: async () => {
      const request: DeploymentRequest = { name: files.length === 1 ? files[0]!.name : count(files.length, 'file'), files: await readFiles(files) }
      return postJson<Deployment>('/deployments', JSON.stringify(request))
    },
    onSuccess: () => {
      if (input.current) input.current.value = ''
      setFiles([])
      void client.resetQueries({ queryKey: ['list', 'process-definitions'] })
    },
  })
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (files.length === 0) input.current?.focus()
    else if (!deploy.isPending) deploy.mutate()
  }
  return (
    <div className="space-y-4">
      <form onSubmit={submit} className="space-y-3">
        <input
          ref={input}
          type="file"
          multiple
          accept=".bpmn,.xml"
          // Other files would hide the result of this deployment.
          disabled={deploy.isPending}
          aria-label="BPMN files"
          className="w-full rounded-md text-ink-muted file:mr-3 file:min-h-control file:cursor-pointer file:rounded-md file:border-0 file:bg-sunk file:px-3 file:text-body-strong file:text-ink hover:file:bg-line"
          onChange={(event) => {
            deploy.reset()
            setFiles([...(event.target.files ?? [])])
          }}
        />
        <Button type="submit" variant="primary" icon="upload" className="min-h-10.5 w-full" aria-disabled={files.length === 0 || deploy.isPending}>
          {deploy.isPending ? 'Deploying…' : files.length === 0 ? 'Deploy files' : `Deploy ${count(files.length, 'file')}`}
        </Button>
      </form>
      {deploy.error instanceof FileError && <p role="alert" className="text-danger"><Plain>{deploy.error.message}</Plain></p>}
      {deploy.error && !(deploy.error instanceof FileError) && <Problem error={deploy.error} />}
      {deploy.error instanceof ApiError && deploy.error.diagnostics.length > 0 && <Reports files={names} diagnostics={deploy.error.diagnostics} />}
      {deploy.data && (
        <div role="status" className="space-y-1 rounded-md bg-sunk px-3.5 py-2.5">
          <p className="font-semibold">Deployed {count(deploy.data.definitions.length, 'process', 'processes')}. Open one to start it.</p>
          <ul>
            {deploy.data.definitions.map((d) => (
              <li key={d.id}><Link to="/operate/processes/$id" params={{ id: d.id }} className={linkClass}><Plain>{d.key}</Plain></Link>, version {d.version}</li>
            ))}
          </ul>
        </div>
      )}
      {deploy.data && deploy.data.warnings.length > 0 && <Reports files={[]} diagnostics={deploy.data.warnings} />}
    </div>
  )
}

function Reports({ files, diagnostics }: { files: string[]; diagnostics: ModelDiagnostic[] }) {
  return (
    <div className="space-y-3 border-t border-line pt-4">
      {byFile(files, diagnostics).map(({ file, items }) => (
        <div key={file}>
          <h3 className="text-body-strong"><Plain>{file}</Plain></h3>
          {items.length === 0 && <p className="text-ink-muted">{allReported(diagnostics) ? 'No problems found.' : 'Not reported, because there are too many problems. Fix the others first.'}</p>}
          <ul>
            {items.map((item, index) => (
              <li key={index} className="py-1.5">
                <span className={`font-semibold ${item.severity === 'error' ? 'text-danger' : 'text-state-suspended'}`}>
                  {{ error: 'Error', warning: 'Warning' }[item.severity] ?? item.severity}
                </span>
                {' '}<span className="text-ink-muted">{placeOf(item)}</span>{' '}
                <code>{item.code}</code>
                {item.elementId != null && <> in <Plain mono>{item.elementId}</Plain></>}
                <div><Plain>{item.message}</Plain></div>
              </li>
            ))}
          </ul>
        </div>
      ))}
    </div>
  )
}
