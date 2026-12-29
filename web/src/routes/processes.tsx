import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useRef, useState, type FormEvent } from 'react'
import { List } from '../components/list.tsx'
import { OperatePages } from '../components/shell.tsx'
import { Button, linkClass, PageTitle, Plain, Problem, Section, Short, Time } from '../components/ui.tsx'
import { postJson } from '../lib/api.ts'
import type { Deployment, DeploymentRequest, ModelDiagnostic, ProcessDefinition } from '../lib/api-types.ts'
import { allReported, byFile, decodeModel, placeOf } from '../lib/models.ts'
import { ApiError } from '../lib/problems.ts'
import { useList } from '../lib/queries.ts'

export function ProcessesPage() {
  const pages = useList<ProcessDefinition>('process-definitions', new URLSearchParams({ latest: 'true' }))
  return (
    <>
      <PageTitle title="Processes" above={<OperatePages />} />
      <Deploy />
      <Section title="Latest versions" actions={<Button onClick={pages.refresh}>Refresh</Button>}>
        <List
          label="Processes"
          pages={pages}
          linkTitle="Process"
          link={(d, props) => <Link to="/operate/processes/$id" params={{ id: d.id }} title={d.name || d.key} {...props}><bdi>{d.name || d.key}</bdi></Link>}
          columns={[
            { title: 'Key', wide: true, cell: (d) => <Short mono>{d.key}</Short> },
            { title: 'Version', width: 'w-24', cell: (d) => <span className="tabular">{d.version}</span> },
            { title: 'Deployed', wide: true, width: 'w-48', cell: (d) => <Time value={d.createdAt} /> },
          ]}
          empty="No process is deployed yet. Choose a BPMN file above and deploy it."
        />
      </Section>
    </>
  )
}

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
    <Section title="Deploy models">
      <form onSubmit={submit} className="flex flex-wrap items-center gap-3 p-4">
        <input
          ref={input}
          type="file"
          multiple
          accept=".bpmn,.xml"
          // Other files would hide the result of this deployment.
          disabled={deploy.isPending}
          aria-label="BPMN files"
          className="max-w-full rounded-md text-ink-muted file:mr-3 file:min-h-control file:cursor-pointer file:rounded-md file:border file:border-solid file:border-line-strong file:bg-surface file:px-3 file:text-body-strong file:text-ink hover:file:bg-hover"
          onChange={(event) => {
            deploy.reset()
            setFiles([...(event.target.files ?? [])])
          }}
        />
        <Button type="submit" variant="primary" aria-disabled={files.length === 0 || deploy.isPending}>
          {deploy.isPending ? 'Deploying…' : files.length === 0 ? 'Deploy files' : `Deploy ${count(files.length, 'file')}`}
        </Button>
      </form>
      {deploy.error instanceof FileError && <p role="alert" className="px-4 pb-4 text-danger"><Plain>{deploy.error.message}</Plain></p>}
      {deploy.error && !(deploy.error instanceof FileError) && <Problem error={deploy.error} />}
      {deploy.error instanceof ApiError && deploy.error.diagnostics.length > 0 && <Reports files={names} diagnostics={deploy.error.diagnostics} />}
      {deploy.data && (
        <div role="status" className="space-y-1 px-4 pb-4">
          <p className="font-semibold">Deployed {count(deploy.data.definitions.length, 'process', 'processes')}. Open one to start it.</p>
          <ul>
            {deploy.data.definitions.map((d) => (
              <li key={d.id}><Link to="/operate/processes/$id" params={{ id: d.id }} className={linkClass}><Plain>{d.key}</Plain></Link>, version {d.version}</li>
            ))}
          </ul>
        </div>
      )}
      {deploy.data && deploy.data.warnings.length > 0 && <Reports files={[]} diagnostics={deploy.data.warnings} />}
    </Section>
  )
}

function Reports({ files, diagnostics }: { files: string[]; diagnostics: ModelDiagnostic[] }) {
  return (
    <div className="space-y-3 border-t border-line p-4">
      {byFile(files, diagnostics).map(({ file, items }) => (
        <div key={file}>
          <h3 className="text-body-strong"><Plain>{file}</Plain></h3>
          {items.length === 0 && <p className="text-ink-muted">{allReported(diagnostics) ? 'No problems found.' : 'Not reported, because there are too many problems. Fix the others first.'}</p>}
          <ul>
            {items.map((item, index) => (
              <li key={index} className="border-t border-line py-1.5">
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
