import { InfiniteQueryObserver, QueryClient } from '@tanstack/react-query'
import { afterEach, expect, test } from 'vitest'
import { ApiError } from '../src/lib/problems.ts'
import { itemsOf, loadMore, pagesOptions } from '../src/lib/pages.ts'

type Answer = { items: number[]; next?: string } | ApiError
const badCursor = new ApiError({ status: 400, code: 'invalid-cursor', detail: '' })
const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
let stop = () => {}
afterEach(() => {
  stop()
  client.clear()
})

/** A list whose requests get these answers, one after another. */
async function list(...answers: Answer[]) {
  const asked: (string | undefined)[] = []
  const options = pagesOptions(['list'], async (after) => {
    asked.push(after)
    const answer = answers[asked.length - 1]
    if (answer === undefined) throw new Error('One request too many')
    if (answer instanceof ApiError) throw answer
    return answer
  })
  const observer = new InfiniteQueryObserver(client, options)
  stop = observer.subscribe(() => {})
  await observer.refetch({ cancelRefetch: false })
  return {
    asked,
    more: () => loadMore(client, ['list'], () => observer.fetchNextPage()),
    now: () => {
      const { data, hasNextPage, error } = observer.getCurrentResult()
      return { items: itemsOf(data), more: hasNextPage, error }
    },
  }
}

test('only a missing "next" is the end, also after a short or an empty page', async () => {
  const pages = await list({ items: [], next: 'a' }, { items: [1], next: 'b' }, { items: [], next: 'c' }, { items: [2] })
  expect(pages.now()).toMatchObject({ items: [], more: true })
  for (let i = 0; i < 3; i++) expect(await pages.more()).toBe(false)
  expect(pages.asked).toEqual([undefined, 'a', 'b', 'c'])
  expect(pages.now()).toMatchObject({ items: [1, 2], more: false, error: null })
})

test('a refused cursor starts again at the first page', async () => {
  const pages = await list({ items: [1], next: 'old' }, badCursor, { items: [3], next: 'new' })
  expect(await pages.more()).toBe(true)
  expect(pages.asked).toEqual([undefined, 'old', undefined])
  expect(pages.now()).toMatchObject({ items: [3], more: true, error: null })
})

test('another error keeps what is loaded and does not start again', async () => {
  const pages = await list({ items: [1], next: 'a' }, new ApiError({ status: 503, code: 'busy', detail: '' }), { items: [2] })
  expect(await pages.more()).toBe(false)
  expect(pages.now()).toMatchObject({ items: [1], more: true, error: { code: 'busy' } })
  await pages.more()
  expect(pages.now()).toMatchObject({ items: [1, 2], more: false, error: null })
})
