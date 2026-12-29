import { useQuery } from '@tanstack/react-query'
import { useMemo } from 'react'
import { getJson, pathOf } from '../lib/api.ts'
import type { ExternalTaskPage, Instance } from '../lib/api-types.ts'
import { loadExternalTasks } from '../lib/external-tasks.ts'
import { instanceStory } from '../lib/story.ts'

/** One instance with its external tasks, which say whether a worker has failed. The page and the preview share it. */
export function useInstance(id: string) {
  const query = useQuery({ queryKey: ['instance', id], queryFn: ({ signal }) => getJson<Instance>(pathOf('process-instances', id), signal) })
  const instance = query.data
  const workers = instance?.waiting.some((w) => w.waitsFor === 'worker' || instance.moreWaiting) ?? false
  const external = useQuery({
    queryKey: ['external-tasks', id],
    queryFn: ({ signal }) => loadExternalTasks(id, (path) => getJson<ExternalTaskPage>(path, signal)),
    enabled: workers,
  })
  const tasks = useMemo(() => new Map(external.data?.map((task) => [task.id, task])), [external.data])
  const story = useMemo(() => instance && instanceStory(instance, workers ? external.data : []), [instance, workers, external.data])
  return { query, instance, external, tasks, story }
}
