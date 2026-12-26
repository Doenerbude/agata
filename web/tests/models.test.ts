import { expect, test } from 'vitest'
import { allReported, byFile, decodeModel, placeOf } from '../src/lib/models.ts'

const bytes = (...b: number[]) => new Uint8Array(b)

test('a file has to be UTF-8, so that no letter changes on the way', () => {
  expect(decodeModel(new TextEncoder().encode('<a>ü</a>'))).toBe('<a>ü</a>')
  expect(decodeModel(bytes(0xef, 0xbb, 0xbf, 0x3c))).toBe('\ufeff<')
  expect(decodeModel(bytes(0x3c, 0xfc))).toBeUndefined()
  expect(decodeModel(bytes(0xff, 0xfe, 0x3c, 0x00))).toBeUndefined()
})

test('diagnostics are shown with their file, errors first', () => {
  const d = (file: string, severity: string, line?: number) => ({ file, severity, line, code: 'c', message: 'm' })
  const groups = byFile(['a.bpmn', 'b.bpmn'], [d('b.bpmn', 'warning', 1), d('b.bpmn', 'error', 9), d('x', 'error')])
  expect(groups.map((g) => [g.file, g.items.map((i) => i.severity)])).toEqual([['a.bpmn', []], ['b.bpmn', ['error', 'warning']], ['x', ['error']]])
})

test('the place of a diagnostic', () => {
  expect(placeOf({ line: 3, column: 7 })).toBe('Line 3, column 7')
  expect(placeOf({ line: 3, column: null })).toBe('Line 3')
  expect(placeOf({})).toBeUndefined()
})

test('after the limit of diagnostics, a file without any is not called correct', () => {
  const d = (code: string) => ({ file: 'a.bpmn', severity: 'error', code, message: 'm' })
  expect(allReported([d('xml-malformed')])).toBe(true)
  expect(allReported([d('xml-malformed'), d('too-many-diagnostics')])).toBe(false)
})
