import { QueryClient, useInfiniteQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { getJson, getVariables } from './api.ts'
import { itemsOf, loadMore, pagesOptions, type Page } from './pages.ts'
import { ApiError, canRetry } from './problems.ts'

export const createQueryClient = () =>
  new QueryClient({
    defaultOptions: {
      // Without "always", a cancel without a connection would wait and run later by itself.
      mutations: { networkMode: 'always' },
      queries: {
        networkMode: 'always',
        staleTime: 5_000,
        retry: (count, error) => count < 2 && canRetry(error),
        retryDelay: (_, error) => Math.min((error instanceof ApiError && error.retryAfter) || 2, 30) * 1000,
      },
    },
  })

/** They load only when somebody asks for them, so rows do not move. */
function usePages<T>(key: unknown[], load: (after: string | undefined, signal: AbortSignal) => Promise<Page<T>>) {
  const client = useQueryClient()
  // The list that has started again, so that the notice does not stay with other filters.
  const [restarted, setRestarted] = useState<string>()
  const name = JSON.stringify(key)
  const query = useInfiniteQuery(pagesOptions(key, load))
  return {
    /** Which list it is, with its filters. */
    name,
    items: itemsOf(query.data),
    loaded: query.data !== undefined,
    error: query.error,
    busy: query.isFetching,
    more: query.hasNextPage,
    restarted: restarted === name,
    refresh: () => {
      setRestarted(undefined)
      void client.resetQueries({ queryKey: key, exact: true })
    },
    loadMore: async () => {
      setRestarted(undefined)
      if (await loadMore(client, key, query.fetchNextPage)) setRestarted(name)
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
