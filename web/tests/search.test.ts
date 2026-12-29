import { expect, test } from 'vitest'
import { instanceQuery, instanceSearch, processSearch, parseSearch, stringifySearch, taskQuery, taskSearch } from '../src/lib/search.ts'

const id = '019b2c3d-0000-7000-8000-000000000001'

test('texts in the URL stay texts', () => {
  const search = { businessKey: '0123', process: 'a&b=c d+e%', other: 'true' }
  expect(parseSearch(stringifySearch(search))).toEqual(search)
  expect(stringifySearch({ a: undefined, b: '' })).toBe('')
  expect(parseSearch('?a=1&a=2')).toEqual({ a: '1' })
})

test('the API gets only filters that go together', () => {
  const query = (raw: Record<string, string>) => instanceQuery(instanceSearch(raw)).toString()
  expect(query({})).toBe('')
  expect(query({ show: 'active', process: 'order' })).toBe('state=active&definitionKey=order')
  expect(query({ show: 'canceled', businessKey: ' 7 ' })).toBe('state=terminated&businessKey=+7+')
  expect(query({ show: 'failed', process: 'order' })).toBe('failed=true')
  expect(query({ show: 'stuck', businessKey: '1' })).toBe('stuck=true')
  expect(query({ process: 'order', businessKey: '1', definition: id })).toBe(`definitionId=${id}`)
  expect(query({ show: 'nonsense', definition: 'no-uuid' })).toBe('')
})

test('tasks: all, without anybody, of one person, of one instance', () => {
  const query = (raw: Record<string, string>) => taskQuery(taskSearch(raw)).toString()
  expect(query({})).toBe('')
  expect(query({ unassigned: 'true' })).toBe('unassigned=true')
  expect(query({ unassigned: 'no' })).toBe('')
  expect(query({ assignee: 'kim', unassigned: 'true' })).toBe('assignee=kim')
  expect(query({ instance: id, assignee: 'kim' })).toBe(`processInstanceId=${id}`)
})

test('the page of a process filters only by states that go together with a version', () => {
  expect(processSearch({ show: 'active' })).toEqual({ show: 'active' })
  expect(processSearch({ show: 'canceled', process: 'x' })).toEqual({ show: 'canceled' })
  for (const show of ['failed', 'stuck', 'x', undefined]) expect(processSearch({ show })).toEqual({})
})
