import { useQuery } from '@tanstack/react-query'
import { getJson, type ServerInfo } from '../lib/api.ts'

export function HomePage() {
  const info = useQuery({ queryKey: ['info'], queryFn: () => getJson<ServerInfo>('/api/v1/info') })

  return (
    <section className="max-w-xl space-y-4">
      <h1 className="text-2xl font-semibold">Engine status</h1>
      <div className="rounded-lg border border-zinc-200 bg-white p-4 dark:border-zinc-800 dark:bg-zinc-900">
        {info.isPending && <p className="text-zinc-500">Connecting…</p>}
        {info.isError && <p className="text-red-600">Engine not reachable: {info.error.message}</p>}
        {info.data && (
          <dl className="grid grid-cols-[8rem_1fr] gap-y-1 text-sm">
            <dt className="text-zinc-500">Version</dt>
            <dd>{info.data.version}</dd>
            <dt className="text-zinc-500">Node</dt>
            <dd className="font-mono">{info.data.node}</dd>
          </dl>
        )}
      </div>
    </section>
  )
}
