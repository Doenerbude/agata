import type { ExternalTaskItem, ExternalTaskPage } from './api-types.ts'

type Get = (path: string) => Promise<ExternalTaskPage>

/** The oldest tasks of an instance, because it shows the oldest elements that wait. If there are
 * more, also one that has failed, if any, so that the state of the whole instance is right. */
export async function loadExternalTasks(instance: string, get: Get): Promise<ExternalTaskItem[]> {
  const load = (more: object) => get(`/external-tasks?${new URLSearchParams({ processInstanceId: instance, ...more })}`)
  const { items, next } = await load({ order: 'asc', limit: '100' })
  return next === undefined ? items : [...items, ...(await load({ failed: 'true', limit: '1' })).items]
}
