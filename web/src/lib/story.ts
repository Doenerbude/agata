// What the details card says: what happened, why, and what to do next (docs/04-design-system.md, "Page layout").
// Texts from models, workers and the server stay in fields of their own, so that a page can isolate them.
import type { ExternalTaskItem, Instance, JobItem, Waiting } from './api-types.ts'
import type { RetryKind } from './retry.ts'
import { instanceStatus, isJob, waitingStatus, type Status } from './states.ts'

export interface RetryTarget {
  kind: RetryKind
  id: string
  element: string
  topic?: string | null
  lockExpiresAt?: string | null
}

/** The one obvious next step. */
export type NextStep = { kind: 'retry'; target: RetryTarget } | { kind: 'task'; id: string } | { kind: 'cancel' }

export interface Story {
  status: Status
  /** The element of the model that it is about. */
  element?: string
  /** Its ID, if `element` is its name. */
  elementId?: string
  title: string
  why: string
  /** The words of a worker or of the server. */
  message?: { from: string; text: string; code?: string }
  /** The topic of a worker. */
  topic?: string
  at?: { label: string; time: string }
  next?: string
  action?: NextStep
  /** What else there is to know about the instance. */
  rest?: string
}

const failed: Status = { icon: 'incident', label: 'Failed' }
const correct = 'Correct the cause, then try it again.'

const messageOf = (text: string | null | undefined): Pick<Story, 'message'> => (text ? { message: { from: 'Message of the worker', text } } : {})
const errorOf = (error: JobItem['error']): Pick<Story, 'message'> => (error ? { message: { from: 'Message of the server', text: error.message, code: error.code } } : {})

export function failedTask({ id, elementId, topic, errorMessage, lockExpiresAt }: Pick<ExternalTaskItem, 'id' | 'elementId' | 'topic' | 'errorMessage' | 'lockExpiresAt'>): Story {
  return {
    status: failed,
    element: elementId,
    title: 'A worker could not do its work',
    why: `No attempts are left, so the process waits here.${errorMessage ? '' : ' The worker sent no message.'}`,
    ...messageOf(errorMessage),
    topic,
    next: correct,
    action: { kind: 'retry', target: { kind: 'external-tasks', id, element: elementId, topic, lockExpiresAt } },
  }
}

export function failedJob({ id, kind, dueAt, error }: Pick<JobItem, 'id' | 'kind' | 'dueAt' | 'error'>, element: string): Story {
  const isStart = kind === 'timer_start'
  return {
    status: failed,
    element,
    title: isStart ? 'A timer could not start the process' : 'The server could not go on',
    why: `No attempts are left, so ${isStart ? 'this instance was not started' : 'the process waits here'}.${error ? '' : ' The server kept no message.'}`,
    ...errorOf(error),
    ...(isStart && dueAt && { at: { label: 'Time', time: dueAt } }),
    next: correct,
    action: { kind: 'retry', target: { kind: 'jobs', id, element } },
  }
}

export const stuckStory: Story = {
  status: { icon: 'incident', label: 'Stuck' },
  title: 'This instance can never go on',
  why: 'Only parallel joins wait, and no path can reach them.',
  next: 'Cancel it, then correct the model.',
  action: { kind: 'cancel' },
}

const left = (retries: number, next: string) => `${retries} ${retries === 1 ? 'attempt is' : 'attempts are'} left, so ${next}.`

/** What one element waits for, if nothing has failed. */
function waitingStory(waiting: Waiting, task: ExternalTaskItem | undefined): Omit<Story, 'status'> {
  const { id, elementId: element, waitsFor, job } = waiting
  const topic = waiting.topic ?? undefined
  if (waitingStatus(waiting, task).icon === 'job-retrying') {
    return job
      ? { element, title: 'An attempt has failed', why: left(job.retries, 'it goes on by itself'), ...errorOf(job.error), ...(job.nextAttemptAt && { at: { label: 'Next attempt', time: job.nextAttemptAt } }) }
      : { element, title: 'An attempt has failed', why: left(task?.retries ?? 0, 'a worker can try it again'), ...messageOf(task?.errorMessage), topic }
  }
  switch (waitsFor) {
    case 'user': return { element, title: 'A person has to do a task', why: 'The process goes on when the task is completed.', action: { kind: 'task', id } }
    case 'worker': return { element, title: 'A worker does the next step', why: 'The process goes on when a worker has completed it.', topic }
    case 'job': return { element, title: 'The server does the next step', why: 'It goes on by itself.', ...(job?.nextAttemptAt && { at: { label: 'Next attempt', time: job.nextAttemptAt } }) }
    case 'message': return { element, title: 'It waits for a message', why: waiting.messageName ? `The process goes on when the message “${waiting.messageName}” arrives.` : 'The process goes on when the message arrives.' }
    case 'timer': return { element, title: 'A timer waits for its time', why: 'Then the process goes on by itself.', ...(job?.dueAt && { at: { label: 'Time', time: job.dueAt } }) }
    case 'paths': return { element, title: 'A join waits for its other paths', why: 'It goes on when they arrive.' }
    default: return { element, title: 'This instance waits', why: 'This version of the UI does not know what it waits for.' }
  }
}

/** The smaller, the more a person wants to know it. */
function urgency(waiting: Waiting, task: ExternalTaskItem | undefined): number {
  if (waitingStatus(waiting, task).icon === 'job-retrying') return 0
  const at = ['user', 'worker', 'job', 'message', 'timer', 'paths'].indexOf(waiting.waitsFor)
  return at < 0 ? 7 : at + 1
}

const others = (count: number, one: string, many: string) => (count === 0 ? [] : [count === 1 ? `One more element ${one}.` : `${count} more elements ${many}.`])

/** `tasks` are the external tasks of the instance, if they are loaded. */
export function instanceStory(instance: Instance, tasks: ExternalTaskItem[] | undefined): Story {
  const { waiting, moreWaiting, stuck, state, endedAt } = instance
  if (endedAt != null || state !== 'active') {
    const at = endedAt != null ? { at: { label: 'Ended', time: endedAt } } : {}
    const status = instanceStatus({ state, stuck: false })
    if (state === 'completed') return { status, title: 'The process has ended', why: 'It has reached its end. Its variables stay readable.', ...at }
    if (state === 'terminated') return { status, title: 'This instance was canceled', why: 'The process has stopped, and its open tasks are gone. Its variables stay readable.', ...at }
    return { status, title: 'This state is unknown here', why: 'This version of the UI does not know it. Reload the page, or update the server.', ...at }
  }

  const byId = new Map(tasks?.map((task) => [task.id, task]))
  const shown = new Set(waiting.map((w) => w.id))
  const shownFailures = waiting.flatMap((w) => {
    const task = byId.get(w.id)
    if (waitingStatus(w, task).icon !== 'job-failed') return []
    return [isJob(w) ? failedJob({ id: w.id, kind: w.job?.kind ?? '', error: w.job?.error }, w.elementId) : failedTask({ ...task!, topic: w.topic ?? task!.topic })]
  })
  // Also one that is too far down for the list of what waits.
  const failures = [...shownFailures, ...(tasks ?? []).filter((task) => task.retries === 0 && !shown.has(task.id)).map(failedTask)]
  const more = moreWaiting ? ['More elements wait than the list shows.'] : []
  const restOf = (count: number) => (moreWaiting ? [] : others(count, 'waits', 'wait'))
  const join = (...sentences: string[]) => (sentences.length === 0 ? undefined : sentences.join(' '))

  const [first] = failures
  if (first) return { ...first, rest: join(...others(failures.length - 1, 'has failed', 'have failed'), ...restOf(waiting.length - shownFailures.length), ...more) }
  if (stuck) return { ...stuckStory, rest: join(...more) }

  const status = instanceStatus(instance)
  if (waiting.length === 0) return { status, title: 'Nothing waits right now', why: 'The process is on its way to the next step.', next: 'Refresh the page to see how it goes on.', rest: join(...more) }
  const [next] = waiting.toSorted((a, b) => urgency(a, byId.get(a.id)) - urgency(b, byId.get(b.id)))
  const isOpen = waiting.some((w) => w.waitsFor === 'worker' && !byId.has(w.id))
  return {
    status,
    ...waitingStory(next!, byId.get(next!.id)),
    ...(isOpen && { next: `Whether ${waiting.length === 1 ? 'it' : 'something'} has failed is not known here yet.` }),
    rest: join(...restOf(waiting.length - 1), ...more),
  }
}

/** Shows the names of the model instead of IDs, where there are any. */
export function withNames(story: Story, nameOf: (id: string) => string | undefined): Story {
  const { element, action } = story
  const name = element === undefined ? undefined : nameOf(element)
  if (name === undefined) return story
  return { ...story, element: name, elementId: element, ...(action?.kind === 'retry' && { action: { ...action, target: { ...action.target, element: name } } }) }
}
