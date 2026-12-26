import { expect, test } from 'vitest'
import { instanceStatus, taskStatus, waitingStatus } from '../src/lib/states.ts'
import { formatTime } from '../src/lib/time.ts'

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
  expect(waitingStatus(waiting({ waitsFor: 'moon' })).label).toBe('Waiting')
})

test('tasks: overdue before due soon before the assignee', () => {
  const now = Date.parse('2026-12-26T12:00:00Z')
  const label = (dueAt: string | null, assignee: string | null) => taskStatus({ dueAt, assignee }, now).label
  expect(label('2026-12-26T11:59:59Z', 'kim')).toBe('Overdue')
  expect(label('2026-12-27T12:00:00Z', null)).toBe('Due soon')
  expect(label('2026-12-27T12:00:01Z', 'kim')).toBe('Assigned')
  expect(label('not a date', null)).toBe('Unassigned')
})

test('times are local and in ISO order; what is no time stays as it is', () => {
  expect(formatTime('2026-01-02T03:04:05Z', 'UTC')).toBe('2026-01-02 03:04:05')
  expect(formatTime('2026-07-02T22:04:05.123456Z', 'Europe/Berlin')).toBe('2026-07-03 00:04:05')
  expect(formatTime('soon')).toBe('soon')
})
