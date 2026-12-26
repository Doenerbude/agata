import { expect, test } from 'vitest'
import { parseExact } from '../src/lib/exact-json.ts'
import { draftOf, encodeVariables, readVariables, type Draft } from '../src/lib/variables.ts'

const draft = (name: string, kind: Draft['kind'], text: string): Draft => ({ id: 0, name, kind, text })
const encode = (...drafts: Draft[]) => encodeVariables(drafts.map((d, id) => ({ ...d, id })))

test('reads a page of variables', () => {
  const page = readVariables(parseExact(`{"variables":{
    "big":{"type":"number","value":9007199254740993},
    "html":{"type":"string","value":"<b>x</b>"},
    "none":{"type":"null","value":null},
    "ok":{"type":"bool","value":false},
    "doc":{"type":"json","value":{"a":[1.10]}},
    "huge":{"type":"json","omitted":"too-large"},
    "bad":{"type":"string","omitted":"unreadable"},
    "later":{"type":"color","value":"red","shade":3}},"next":"abc"}`))
  expect(page.next).toBe('abc')
  expect(page.items.map((v) => [v.name, v.type, v.text, v.missing])).toEqual([
    ['big', 'number', '9007199254740993', undefined],
    ['html', 'string', '<b>x</b>', undefined],
    ['none', 'null', 'null', undefined],
    ['ok', 'bool', 'false', undefined],
    ['doc', 'json', '{\n  "a": [\n    1.10\n  ]\n}', undefined],
    ['huge', 'json', undefined, 'too-large'],
    ['bad', 'string', undefined, 'unreadable'],
    ['later', 'color', 'red', undefined],
  ])
})

test('an answer without variables is an error, not a crash later', () => {
  for (const text of ['[]', '{}', '{"variables":[]}', '3']) expect(() => readVariables(parseExact(text)), text).toThrow()
})

test('sends every digit, and texts as texts', () => {
  const result = encode(
    draft('n', 'number', ' 9007199254740993 '), draft('t', 'string', '12 "x"\n'), draft('b', 'bool', 'true'),
    draft('j', 'json', '{"a": 12345678901234567890}'), draft('d', 'date', '2026-12-24'), draft('z', 'null', 'ignored'),
    draft('__proto__', 'string', ''))
  expect(result).toEqual({ ok: true, json: '{"n":{"value":9007199254740993},"t":{"type":"string","value":"12 \\"x\\"\\n"},'
    + '"b":{"type":"bool","value":true},"j":{"type":"json","value":{"a": 12345678901234567890}},"d":{"type":"date","value":"2026-12-24"},'
    + '"z":{"type":"null","value":null},"__proto__":{"type":"string","value":""}}' })
})

test('rows that nobody has touched are left out', () => {
  expect(encode(draft('', 'string', ''))).toEqual({ ok: true, json: '{}' })
})

test('says what is wrong with a value and how to write it', () => {
  const error = (d: Draft) => {
    const result = encode(d)
    return result.ok ? undefined : result.errors.get(0)
  }
  expect(error(draft('a', 'number', '249,90'))).toEqual({ field: 'text', message: '"249,90" is not a number. Use a point: 249.90.' })
  for (const text of ['', 'x', '1.', '.5', '007', '1.200,50', 'NaN', '0x10']) expect(error(draft('a', 'number', text))?.field, text).toBe('text')
  expect(error(draft('a', 'json', '{a: 1}'))?.message).toMatch(/not valid JSON/)
  expect(error(draft('a', 'date', '24.12.2026'))?.message).toMatch(/2026-12-24/)
  expect(error(draft('a', 'datetime', 'today'))?.message).toMatch(/2026-12-24T18:00:00\+01:00/)
  expect(error(draft('', 'string', 'x'))).toEqual({ field: 'name', message: 'Give this variable a name, or remove it.' })
})

test('a name can come only once', () => {
  const result = encode(draft('a', 'string', '1'), draft('a', 'string', '2'))
  expect(result.ok ? [] : [...result.errors.keys()]).toEqual([1])
})

test('a JSON value whose decimals came as texts cannot be sent back without a change of types', () => {
  const [variable] = readVariables(parseExact('{"variables":{"doc":{"type":"json","value":{"n":"1.10"},"converted":true}}}')).items
  expect(variable?.converted).toBe(true)
  expect(draftOf(variable!, 1)).toBeUndefined()
})

/** What is sent if somebody opens a variable of the API, changes its text or not, and saves it. */
function sent(answer: string, text?: string): unknown {
  const [variable] = readVariables(parseExact(`{"variables":{"v":${answer}}}`)).items
  const opened = draftOf(variable!, 1)
  if (!opened) return undefined
  const result = encodeVariables([text === undefined ? opened : { ...opened, text }])
  return result.ok ? result.json : [...result.errors.values()].map((e) => e.message)
}

test('a variable keeps its type, unchanged and changed', () => {
  const cases: [answer: string, text: string, changed: string][] = [
    ['{"type":"string","value":"12"}', '13', '{"type":"string","value":"13"}'],
    ['{"type":"bool","value":true}', 'false', '{"type":"bool","value":false}'],
    ['{"type":"decimal","value":"1.10"}', '1.20', '{"type":"decimal","value":"1.20"}'],
    ['{"type":"decimal","value":"12345678901234567890.10"}', '1', '{"type":"decimal","value":"1"}'],
    ['{"type":"date","value":"2026-12-24"}', '2026-12-25', '{"type":"date","value":"2026-12-25"}'],
    ['{"type":"datetime","value":"2026-12-24T18:00:00+01:00"}', '2026-12-24T19:00:00Z', '{"type":"datetime","value":"2026-12-24T19:00:00Z"}'],
  ]
  for (const [answer, text, changed] of cases) {
    expect(sent(answer), answer).toBe(`{"v":${answer}}`)
    expect(sent(answer, text), answer).toBe(`{"v":${changed}}`)
  }
  expect(sent('{"type":"null","value":null}')).toBe('{"v":{"type":"null","value":null}}')
  // The server gives a number without a type the same type again.
  expect(sent('{"type":"number","value":9007199254740993}')).toBe('{"v":{"value":9007199254740993}}')
  expect(sent('{"type":"number","value":1.5}', '2')).toBe('{"v":{"value":2}}')
  expect(sent('{"type":"json","value":{"a":[1.0,"x"]}}')).toBe('{"v":{"type":"json","value":{\n  "a": [\n    1.0,\n    "x"\n  ]\n}}}')
  expect(sent('{"type":"json","value":[]}', '[2]')).toBe('{"v":{"type":"json","value":[2]}}')
  expect(sent('{"type":"color","value":"red"}')).toBeUndefined()
  expect(sent('{"type":"json","omitted":"too-large"}')).toBeUndefined()
  expect(sent('{"type":"decimal","value":"1.10"}', '1,20')).toEqual(['"1,20" is not a number. Use a point: 1.20.'])
})

test('JSON is only for lists and objects', () => {
  for (const text of ['5', '"x"', 'null', 'true']) {
    const result = encode(draft('a', 'json', text))
    expect(result.ok ? '' : result.errors.get(0)?.message, text).toMatch(/other type/)
  }
})
