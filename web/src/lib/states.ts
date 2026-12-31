import type { AgataState } from '../components/state-icons.tsx'
import type { ExternalTaskItem, InstanceItem, UserTask, Waiting } from './api-types.ts'

/** How a state looks. A state that this UI does not know has no icon and its own name. */
export interface Status {
  icon?: AgataState
  label: string
}

const instanceStates = new Map<string, Status>([
  ['active', { icon: 'active', label: 'Active' }],
  ['completed', { icon: 'completed', label: 'Completed' }],
  ['terminated', { icon: 'canceled', label: 'Canceled' }],
])

/** `failed`: whether a job or an external task of it has no retries left. The API does not say this in lists. */
export function instanceStatus({ state, stuck }: Pick<InstanceItem, 'state' | 'stuck'>, failed = false): Status {
  if (failed) return { icon: 'incident', label: 'Failed' }
  if (stuck) return { icon: 'incident', label: 'Stuck' }
  return instanceStates.get(state) ?? { icon: undefined, label: state }
}

/** Whether the server does it with a job, which can fail. */
export const isJob = ({ waitsFor }: Pick<Waiting, 'waitsFor'>): boolean => waitsFor === 'job' || waitsFor === 'timer'

/** The element at which a boundary event waits. `undefined` if it is none, or if the activity is not in the list. */
export const activityOf = ({ attachedTo }: Pick<Waiting, 'attachedTo'>, all: Pick<Waiting, 'id' | 'elementId'>[]): string | undefined =>
  attachedTo == null ? undefined : all.find((other) => other.id === attachedTo)?.elementId

const waiting: Status = { icon: 'job-waiting', label: 'Waiting' }
/** An external task that is not loaded: it can have failed. */
const unknown: Status = { label: 'Unknown' }

export function waitingStatus({ waitsFor, job }: Pick<Waiting, 'waitsFor' | 'job'>, task?: Pick<ExternalTaskItem, 'retries'>, stuck = false): Status {
  if (stuck && waitsFor === 'paths') return { icon: 'incident', label: 'Stuck' }
  const work = isJob({ waitsFor }) ? job : waitsFor === 'worker' ? task : undefined
  if (work?.retries === 0) return { icon: 'job-failed', label: 'Failed' }
  if (waitsFor === 'worker' && !task) return unknown
  if (waitsFor === 'worker') return work?.retries == null ? waiting : { icon: 'job-retrying', label: 'Retrying' }
  if (!job) return waiting
  if (job.error) return { icon: 'job-retrying', label: 'Retrying' }
  return job.nextAttemptAt ? waiting : { icon: 'job-running', label: 'Running' }
}

const day = 24 * 60 * 60 * 1000

/** How urgent a task is, if it is, and then whether somebody has it. */
export function taskStatuses({ dueAt, assignee }: Pick<UserTask, 'dueAt' | 'assignee'>, now = Date.now()): Status[] {
  const left = dueAt ? Date.parse(dueAt) - now : Number.NaN
  const who: Status = assignee ? { icon: 'task-others', label: 'Assigned' } : { icon: 'task-unassigned', label: 'Unassigned' }
  if (left < 0) return [{ icon: 'task-overdue', label: 'Overdue' }, who]
  if (left <= day) return [{ icon: 'task-due-soon', label: 'Due soon' }, who]
  return [who]
}

/** Only the most important state. */
export const taskStatus = (task: Pick<UserTask, 'dueAt' | 'assignee'>, now = Date.now()): Status => taskStatuses(task, now)[0]!
