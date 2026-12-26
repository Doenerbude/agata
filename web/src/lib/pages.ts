import type { InfiniteData, QueryClient } from '@tanstack/react-query'
import { ApiError } from './problems.ts'

export interface Page<T> {
  items: T[]
  next?: string
}

type Load<T> = (after: string | undefined, signal: AbortSignal) => Promise<Page<T>>

/** Pages behind a cursor. */
export const pagesOptions = <T>(key: readonly unknown[], load: Load<T>) => ({
  queryKey: key,
  queryFn: ({ pageParam, signal }: { pageParam: string | undefined; signal: AbortSignal }) => load(pageParam, signal),
  initialPageParam: undefined as string | undefined,
  // Only a missing `next` is the end: a page can be short, or even empty.
  getNextPageParam: (page: Page<T>) => page.next,
  refetchOnWindowFocus: false,
})

export const itemsOf = <T>(data: InfiniteData<Page<T>, unknown> | undefined): T[] => data?.pages.flatMap((page) => page.items) ?? []

/** Loads the next page. If the server refuses the cursor, the list starts again, and the result is `true`. */
export async function loadMore(client: QueryClient, key: readonly unknown[], fetchNext: () => Promise<{ error: unknown }>): Promise<boolean> {
  const { error } = await fetchNext()
  if (!(error instanceof ApiError) || error.code !== 'invalid-cursor') return false
  await client.resetQueries({ queryKey: key, exact: true })
  return true
}
