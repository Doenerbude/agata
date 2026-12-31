import { expect, test } from 'vitest'
import { activityOf, instanceStatus, taskStatus, taskStatuses, waitingStatus } from '../src/lib/states.ts'
import { formatAge, formatTime } from '../src/lib/time.ts'

const waiting = (more: object) => ({ id: '1', elementId: 'A', elementType: 'task', waitsFor: 'job', ...more })
const job = (retries: number, more = {}) => waiting({ job: { retries, ...more } })

test('instances: the most urgent state first, unknown ones by name', () => {
  expect(instanceStatus({ state: 'active', stuck: false })).toEqual({ icon: 'active', label: 'Active' })
  expect(instanceStatus({ state: 'active', stuck: true })).toEqual({ icon: 'incident', label: 'Stuck' })
  expect(instanceStatus({ state: 'active', stuck: true }, true)).toEqual({ icon: 'incident', label: 'Failed' })
  expect(instanceStatus({ state: 'terminated', stuck: false }).label).toBe('Canceled')
  expect(instanceStatus({ state: 'frozen', stuck: false })).toEqual({ icon: undefined, label: 'frozen' })
  expect(instanceStatus({ state: 'constructor', stuck: false }).label).toBe('constructor')
})

test('what waits', () => {
  expect(waitingStatus(job(0)).label).toBe('Failed')
  expect(waitingStatus(job(2, { error: { code: 'execution-failed', message: '' } })).label).toBe('Retrying')
  expect(waitingStatus(job(3, { nextAttemptAt: '2026-01-01T00:00:00Z' })).label).toBe('Waiting')
  expect(waitingStatus(job(3)).label).toBe('Running')
  expect(waitingStatus(waiting({ waitsFor: 'worker' }), { retries: 0 }).label).toBe('Failed')
  expect(waitingStatus(waiting({ waitsFor: 'worker' }), { retries: 2 }).label).toBe('Retrying')
  expect(waitingStatus(waiting({ waitsFor: 'worker' }), { retries: null }).label).toBe('Waiting')
  expect(waitingStatus(waiting({ waitsFor: 'worker' }))).toEqual({ label: 'Unknown' })
  expect(waitingStatus(waiting({ waitsFor: 'message', messageName: 'paid' })).label).toBe('Waiting')
  expect(waitingStatus(waiting({ waitsFor: 'moon' })).label).toBe('Waiting')
  const timer = (job: object) => waitingStatus(waiting({ waitsFor: 'timer', job: { kind: 'timer', priority: 0, retries: 3, nextAttemptAt: 't', ...job } })).label
  expect([timer({}), timer({ error: { code: 'c', message: 'm' } }), timer({ retries: 0 }), timer({ nextAttemptAt: null })]).toEqual(['Waiting', 'Retrying', 'Failed', 'Running'])
  expect(waitingStatus(waiting({ waitsFor: 'paths' })).label).toBe('Waiting')
  expect(waitingStatus(waiting({ waitsFor: 'paths' }), undefined, true)).toEqual({ icon: 'incident', label: 'Stuck' })
})

test('the activity of a boundary event', () => {
  const all = [{ id: 'a', elementId: 'Approve' }, { id: 'b', elementId: 'Pay' }]
  expect(activityOf({ attachedTo: 'b' }, all)).toBe('Pay')
  // Not a boundary event, or the list is cut.
  expect(activityOf({}, all)).toBeUndefined()
  expect(activityOf({ attachedTo: null }, all)).toBeUndefined()
  expect(activityOf({ attachedTo: 'c' }, all)).toBeUndefined()
})

test('tasks: overdue before due soon before the assignee', () => {
  const now = Date.parse('2026-12-26T12:00:00Z')
  const label = (dueAt: string | null, assignee: string | null) => taskStatus({ dueAt, assignee }, now).label
  expect(label('2026-12-26T11:59:59Z', 'kim')).toBe('Overdue')
  expect(label('2026-12-27T12:00:00Z', null)).toBe('Due soon')
  expect(label('2026-12-27T12:00:01Z', 'kim')).toBe('Assigned')
  expect(label('not a date', null)).toBe('Unassigned')
})

test('a task shows how urgent it is and who has it', () => {
  const now = Date.parse('2026-12-26T12:00:00Z')
  const labels = (dueAt: string | null, assignee: string | null) => taskStatuses({ dueAt, assignee }, now).map((status) => status.label)
  expect(labels('2026-12-26T11:59:59Z', 'kim')).toEqual(['Overdue', 'Assigned'])
  expect(labels('2026-12-26T13:00:00Z', null)).toEqual(['Due soon', 'Unassigned'])
  expect(labels(null, 'kim')).toEqual(['Assigned'])
})

test('times are local and in ISO order; what is no time stays as it is', () => {
  expect(formatTime('2026-01-02T03:04:05Z', 'UTC')).toBe('2026-01-02 03:04:05')
  expect(formatTime('2026-07-02T22:04:05.123456Z', 'Europe/Berlin')).toBe('2026-07-03 00:04:05')
  expect(formatTime('soon')).toBe('soon')
})

test('ages are short, and a clock that is behind shows no negative one', () => {
  const now = Date.parse('2026-12-26T12:00:00Z')
  const age = (iso: string) => formatAge(iso, now)
  expect(['2026-12-26T11:59:30Z', '2026-12-26T12:00:30Z', '2026-12-26T11:58:59Z', '2026-12-26T10:59:00Z', '2026-12-25T12:00:01Z', '2026-12-24T12:00:00Z'].map(age))
    .toEqual(['just now', 'just now', '1 min ago', '1 h ago', '23 h ago', '2 days ago'])
  expect(age('2026-12-25T12:00:00Z')).toBe('1 day ago')
  expect(age('soon')).toBe('soon')
})
