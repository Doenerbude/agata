// Hand-written until the UI uses more of docs/openapi.json; then generated from it.
export interface ServerInfo {
  name: string
  version: string
  node: string
}

export async function getJson<T>(path: string): Promise<T> {
  const res = await fetch(path, { headers: { Accept: 'application/json' } })
  if (!res.ok) throw new Error(`${res.status} ${res.statusText}`)
  return (await res.json()) as T
}
