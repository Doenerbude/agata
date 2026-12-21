import { useQuery } from '@tanstack/react-query'
import { getJson, type ServerInfo } from '../lib/api.ts'

export function HomePage() {
  const info = useQuery({ queryKey: ['info'], queryFn: () => getJson<ServerInfo>('/api/v1/info') })

  return (
    <section className="max-w-xl space-y-4">
      <h1 className="text-title">Engine status</h1>
      <div className="border border-line bg-surface p-4">
        {info.isPending && <p className="text-ink-muted">Connecting…</p>}
        {info.isError && <p className="text-danger">The engine did not answer ({info.error.message}). Check that it is running, then reload.</p>}
        {info.data && (
          <dl className="grid grid-cols-[8rem_1fr] gap-y-1 text-body">
            <dt className="text-ink-muted">Version</dt>
            <dd>{info.data.version}</dd>
            <dt className="text-ink-muted">Node</dt>
            <dd className="font-mono text-code">{info.data.node}</dd>
          </dl>
        )}
      </div>
    </section>
  )
}
