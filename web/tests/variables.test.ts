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

test('a variable can be changed in its own type', () => {
  const [big, doc, later, gone, exact] = readVariables(parseExact(`{"variables":{"big":{"type":"number","value":9007199254740993},
    "doc":{"type":"json","value":[1.0]},"later":{"type":"color","value":"red"},"gone":{"type":"json","omitted":"too-large"},"exact":{"type":"decimal","value":"1.10"}}}`)).items
  expect(draftOf(big!, 1)).toEqual({ id: 1, name: 'big', kind: 'number', text: '9007199254740993' })
  expect(draftOf(doc!, 1)?.kind).toBe('json')
  expect(draftOf(exact!, 1)).toEqual({ id: 1, name: 'exact', kind: 'number', text: '1.10' })
  expect(draftOf(later!, 1)).toBeUndefined()
  expect(draftOf(gone!, 1)).toBeUndefined()
})
