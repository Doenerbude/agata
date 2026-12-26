import { expect, test } from 'vitest'
import type { ExternalTaskItem, ExternalTaskPage } from '../src/lib/api-types.ts'
import { loadExternalTasks } from '../src/lib/external-tasks.ts'

/** Answers as docs/api.md says: at most 100, the newest first unless `order=asc`. */
function server(tasks: Pick<ExternalTaskItem, 'id' | 'retries'>[]) {
  const asked: string[] = []
  const get = async (path: string): Promise<ExternalTaskPage> => {
    asked.push(path)
    const query = new URL(path, 'http://x').searchParams
    const found = tasks.filter((t) => query.get('failed') !== 'true' || t.retries === 0)
    const sorted = query.get('order') === 'asc' ? found : found.toReversed()
    const limit = Number(query.get('limit'))
    return { items: sorted.slice(0, limit) as ExternalTaskItem[], ...(sorted.length > limit && { next: 'n' }) }
  }
  return { get, asked }
}
const tasks = (count: number, retries: number | null) => Array.from({ length: count }, (_, i) => ({ id: `t${i}`, retries }))

test('the oldest 100 elements of an instance find their tasks', async () => {
  const loaded = new Map((await loadExternalTasks('i', server(tasks(130, 0)).get)).map((t) => [t.id, t]))
  for (let i = 0; i < 100; i++) expect(loaded.get(`t${i}`)?.retries, `t${i}`).toBe(0)
})

test('a failed task behind the first page is found, and small instances need one request', async () => {
  const many = await loadExternalTasks('i', server([...tasks(120, null), { id: 'last', retries: 0 }]).get)
  expect(many.some((t) => t.id === 'last' && t.retries === 0)).toBe(true)
  const few = server(tasks(100, 0))
  expect(await loadExternalTasks('i', few.get)).toHaveLength(100)
  expect(few.asked).toHaveLength(1)
})
