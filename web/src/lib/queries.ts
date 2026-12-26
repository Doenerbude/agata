import { QueryClient, useInfiniteQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { getJson, getVariables } from './api.ts'
import { ApiError, canRetry } from './problems.ts'

export const createQueryClient = () =>
  new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: 5_000,
        retry: (count, error) => count < 2 && canRetry(error),
        retryDelay: (_, error) => Math.min((error instanceof ApiError && error.retryAfter) || 2, 30) * 1000,
      },
    },
  })

interface Page<T> {
  items: T[]
  next?: string
}

/** Pages behind a cursor. They load only when somebody asks for them, so rows do not move. */
function usePages<T>(key: unknown[], load: (after: string | undefined, signal: AbortSignal) => Promise<Page<T>>) {
  const client = useQueryClient()
  const [restarted, setRestarted] = useState(false)
  const query = useInfiniteQuery({
    queryKey: key,
    queryFn: ({ pageParam, signal }) => load(pageParam, signal),
    initialPageParam: undefined as string | undefined,
    // Only a missing `next` is the end: a page can be short, or even empty.
    getNextPageParam: (page) => page.next,
    refetchOnWindowFocus: false,
  })
  const restart = () => client.resetQueries({ queryKey: key, exact: true })
  return {
    items: query.data?.pages.flatMap((page) => page.items) ?? [],
    loaded: query.data !== undefined,
    error: query.error,
    busy: query.isFetching,
    more: query.hasNextPage,
    restarted,
    refresh: () => {
      setRestarted(false)
      void restart()
    },
    loadMore: async () => {
      setRestarted(false)
      const { error } = await query.fetchNextPage()
      if (error instanceof ApiError && error.code === 'invalid-cursor') {
        setRestarted(true)
        await restart()
      }
    },
  }
}

export type Pages<T> = ReturnType<typeof usePages<T>>

export function useList<T>(kind: string, filters: URLSearchParams, limit = 50) {
  const query = filters.toString()
  return usePages<T>(['list', kind, query, limit], (after, signal) => {
    const all = new URLSearchParams(query)
    all.set('limit', String(limit))
    if (after !== undefined) all.set('after', after)
    return getJson<Page<T>>(`/${kind}?${all}`, signal)
  })
}

export const useVariables = (instance: string) =>
  usePages(['variables', instance], (after, signal) => getVariables(instance, after, signal))
