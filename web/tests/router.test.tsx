import { QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, RouterProvider } from '@tanstack/react-router'
import { renderToString } from 'react-dom/server'
import { expect, test } from 'vitest'
import { createQueryClient } from '../src/lib/queries.ts'
import { router } from '../src/router.tsx'

/** The list that the page at this address asks for: the kind and the filters of the API. */
async function listAt(address: string) {
  const client = createQueryClient()
  router.update({ history: createMemoryHistory({ initialEntries: [address] }) })
  await router.load()
  renderToString(<QueryClientProvider client={client}><RouterProvider router={router} /></QueryClientProvider>)
  return client.getQueryCache().getAll().map((query) => query.queryKey.slice(1, 3).join('?'))
}

test('filters of an address reach the page', async () => {
  expect(await listAt('/operate/instances?show=active&process=order')).toEqual(['process-instances?state=active&definitionKey=order'])
  expect(await listAt('/tasks?assignee=0123')).toEqual(['user-tasks?assignee=0123'])
})

test('filters that the API refuses do not reach the page', async () => {
  expect(await listAt('/operate/instances?show=x')).toEqual(['process-instances?'])
  expect(await listAt('/operate/instances?show=failed&process=a')).toEqual(['process-instances?failed=true'])
  expect(await listAt('/operate/instances?definition=abc')).toEqual(['process-instances?'])
  expect(await listAt('/tasks?assignee=a&unassigned=true')).toEqual(['user-tasks?assignee=a'])
  expect(await listAt('/tasks?instance=abc')).toEqual(['user-tasks?'])
})

test('an open task keeps the list and its filter beside it', async () => {
  const id = '019b2c3d-0000-7000-8000-000000000001'
  const queries = await listAt(`/tasks/${id}?assignee=kim&x=1`)
  expect(queries).toContain('user-tasks?assignee=kim')
  expect(queries).toContain(id)
})
