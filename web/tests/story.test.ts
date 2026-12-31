import { expect, test } from 'vitest'
import type { ExternalTaskItem, Instance, Waiting } from '../src/lib/api-types.ts'
import { failedJob, failedTask, instanceStory, stuckStory, withNames } from '../src/lib/story.ts'

const definition = { id: 'd', key: 'order', version: 3 }
const instance = (waiting: Partial<Waiting>[], more: Partial<Instance> = {}): Instance => ({
  id: 'i', definition, startedAt: '2026-01-01T00:00:00Z', state: 'active', stuck: false, moreWaiting: false,
  waiting: waiting.map((w, index) => ({ id: `w${index}`, elementId: `E${index}`, elementType: 'task', waitsFor: 'user', ...w })), ...more,
})
const task = (id: string, more: Partial<ExternalTaskItem> = {}): ExternalTaskItem => ({
  id, elementId: 'Charge', definition, createdAt: '2026-01-01T00:00:00Z', notSet: [], priority: 0, processInstanceId: 'i', topic: 'pay', ...more,
})

test('a failed external task: the message of the worker, and "Try again"', () => {
  const story = instanceStory(instance([{}, { elementId: 'Charge', waitsFor: 'worker', topic: 'pay' }]), [task('w1', { retries: 0, errorMessage: 'HTTP 503', lockExpiresAt: 'later' })])
  expect(story).toMatchObject({
    status: { icon: 'incident', label: 'Failed' },
    element: 'Charge',
    title: 'A worker could not do its work',
    message: { from: 'Message of the worker', text: 'HTTP 503' },
    next: 'Correct the cause, then try it again.',
    action: { kind: 'retry', target: { kind: 'external-tasks', id: 'w1', element: 'Charge', topic: 'pay', lockExpiresAt: 'later' } },
    rest: 'One more element waits.',
  })
  expect(failedTask(task('x', { retries: 0 })).why).toContain('sent no message')
  expect(failedTask(task('x', { retries: 0 })).message).toBeUndefined()
})

test('a failed job: the message of the server with its code', () => {
  const error = { code: 'expression-failed', message: 'x is not a number' }
  const story = instanceStory(instance([{ waitsFor: 'job', job: { kind: 'async', priority: 0, retries: 0, error } }]), [])
  expect(story).toMatchObject({
    element: 'E0', title: 'The server could not go on', message: { text: 'x is not a number', code: 'expression-failed' },
    action: { kind: 'retry', target: { kind: 'jobs', id: 'w0', element: 'E0' } },
  })
  expect(story.rest).toBeUndefined()
  expect(failedJob({ id: 'j', kind: 'async' }, 'Job').why).toContain('kept no message')
})

test('a start by a timer that has failed: no instance waits, and other starts go on', () => {
  const error = { code: 'execution-failed', message: 'No flow was chosen.' }
  const story = failedJob({ id: 'j', kind: 'timer_start', dueAt: '2026-01-01T09:00:00Z', error }, 'Every morning')
  expect(story).toMatchObject({
    status: { label: 'Failed' }, element: 'Every morning', title: 'A timer could not start the process',
    at: { label: 'Time', time: '2026-01-01T09:00:00Z' }, message: { text: 'No flow was chosen.', code: 'execution-failed' },
    action: { kind: 'retry', target: { kind: 'jobs', id: 'j' } },
  })
  expect(story.why).toBe('No attempts are left, so this instance was not started.')
  expect(failedJob({ id: 'j', kind: 'timer_start' }, 'Job').why).toContain('kept no message')
})

test('several failures: the first one, and how many more', () => {
  const failed = { waitsFor: 'job', job: { kind: 'async', priority: 0, retries: 0 } }
  expect(instanceStory(instance([failed, {}, failed, failed]), []).rest).toBe('2 more elements have failed. One more element waits.')
})

test('a failure outside of the loaded elements still counts', () => {
  const story = instanceStory(instance([{}], { moreWaiting: true }), [task('far', { retries: 0 })])
  expect(story).toMatchObject({ status: { label: 'Failed' }, element: 'Charge', action: { kind: 'retry', target: { id: 'far' } } })
  expect(story.rest).toBe('More elements wait than the list shows.')
  // An instance that has ended has nothing to try again.
  expect(instanceStory(instance([], { state: 'completed', endedAt: '2026-01-02T00:00:00Z' }), [task('far', { retries: 0 })]).status.label).toBe('Completed')
})

test('a task that has come after the instance was read does not spoil the count', () => {
  expect(instanceStory(instance([{}]), [task('new', { retries: 0 })]).rest).toBe('One more element waits.')
})

test('stuck: only canceling helps', () => {
  const story = instanceStory(instance([{ waitsFor: 'paths' }], { stuck: true }), [])
  expect(story).toMatchObject({ status: { icon: 'incident', label: 'Stuck' }, title: 'This instance can never go on', action: { kind: 'cancel' } })
  expect(story).toEqual({ ...stuckStory, rest: undefined })
})

test('what runs normally says who is next', () => {
  const one = (waiting: Partial<Waiting>, tasks: ExternalTaskItem[] = []) => instanceStory(instance([waiting]), tasks)
  expect(one({ waitsFor: 'user' })).toMatchObject({ status: { label: 'Active' }, title: 'A person has to do a task', action: { kind: 'task', id: 'w0' } })
  expect(one({ waitsFor: 'worker', topic: 'pay' }, [task('w0')])).toMatchObject({ title: 'A worker does the next step', topic: 'pay' })
  expect(one({ waitsFor: 'worker', topic: 'pay' }, [task('w0', { retries: 2, errorMessage: 'HTTP 503' })])).toMatchObject({
    title: 'An attempt has failed', why: '2 attempts are left, so a worker can try it again.', message: { text: 'HTTP 503' },
  })
  expect(one({ waitsFor: 'job', job: { kind: 'async', priority: 0, retries: 1, error: { code: 'c', message: 'm' }, nextAttemptAt: 't' } })).toMatchObject({
    title: 'An attempt has failed', why: '1 attempt is left, so it goes on by itself.', at: { label: 'Next attempt', time: 't' },
  })
  expect(one({ waitsFor: 'job', job: { kind: 'async', priority: 0, retries: 3 } }).title).toBe('The server does the next step')
  expect(one({ waitsFor: 'paths' }).title).toBe('A join waits for its other paths')
  expect(one({ waitsFor: 'moon' }).title).toBe('This instance waits')
  expect(one({ waitsFor: 'message', messageName: 'paid' })).toMatchObject({ element: 'E0', title: 'It waits for a message', why: 'The process goes on when the message “paid” arrives.' })
  const timer = { kind: 'timer', priority: 0, retries: 3, dueAt: '2026-12-31T08:00:00Z' }
  expect(one({ waitsFor: 'timer', job: timer })).toMatchObject({ title: 'A timer waits for its time', at: { label: 'Time', time: timer.dueAt } })
  // It has a job, not an external task.
  expect(one({ waitsFor: 'timer', job: { ...timer, retries: 0 } })).toMatchObject({ title: 'The server could not go on', action: { kind: 'retry', target: { kind: 'jobs', id: 'w0' } } })
  expect(instanceStory(instance([]), []).title).toBe('Nothing waits right now')
  // A message says more than a timer that may only end the wait.
  expect(instanceStory(instance([{ waitsFor: 'timer', job: timer }, { waitsFor: 'message' }]), []).title).toBe('It waits for a message')
  for (const kind of ['worker', 'job', 'message', 'timer', 'paths', 'moon']) expect(one({ waitsFor: kind }, [task('w0')]).action).toBeUndefined()
})

test('a retry with the last lock of a worker does not promise more than is known', () => {
  // The worker has never reported how many attempts are left.
  expect(instanceStory(instance([{ waitsFor: 'worker' }]), [task('w0', { retries: null, workerId: 'a', errorMessage: null })]).title).toBe('A worker does the next step')
})

test('without its external tasks, the state is open and nobody is told that all is well', () => {
  const loading = instanceStory(instance([{ waitsFor: 'worker' }]), undefined)
  expect(loading).toMatchObject({ title: 'A worker does the next step', next: 'Whether it has failed is not known here yet.' })
  // Beside a person's task the open question is still named.
  expect(instanceStory(instance([{}, { waitsFor: 'worker' }]), undefined)).toMatchObject({ title: 'A person has to do a task', next: 'Whether something has failed is not known here yet.' })
  // More than the first hundred tasks: some elements of the list have no task.
  expect(instanceStory(instance([{ waitsFor: 'worker' }], { moreWaiting: true }), []).next).toBe('Whether it has failed is not known here yet.')
})

test('the end', () => {
  const ended = { endedAt: '2026-01-02T00:00:00Z' }
  expect(instanceStory(instance([], { state: 'completed', ...ended }), [])).toMatchObject({ status: { icon: 'completed' }, title: 'The process has ended', why: 'It has reached its end. Its variables stay readable.', at: { label: 'Ended', time: ended.endedAt } })
  expect(instanceStory(instance([], { state: 'terminated', ...ended }), [])).toMatchObject({ status: { icon: 'canceled' }, title: 'This instance was canceled' })
  const odd = instanceStory(instance([], { state: 'frozen', ...ended }), [])
  expect(odd.status).toEqual({ icon: undefined, label: 'frozen' })
  expect(odd.title).toBe('This state is unknown here')
})

test('names of the model take the place of IDs, which stay as a detail', () => {
  const story = failedTask(task('x', { retries: 0 }))
  const named = withNames(story, (id) => (id === 'Charge' ? 'Charge payment' : undefined))
  expect(named).toMatchObject({ element: 'Charge payment', elementId: 'Charge', action: { target: { id: 'x', element: 'Charge payment' } } })
  // Without a diagram or a name, the ID stays.
  expect(withNames(story, () => undefined)).toEqual(story)
  expect(withNames(stuckStory, () => 'x')).toEqual(stuckStory)
})
