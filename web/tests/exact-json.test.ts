import { expect, test } from 'vitest'
import { ExactNumber, formatJson, parseExact } from '../src/lib/exact-json.ts'

test('numbers keep every digit', () => {
  for (const digits of ['9007199254740993', '-0', '1.10', '1E400', '123456789012345678901234567890.123456789']) {
    expect(parseExact(digits)).toEqual(new ExactNumber(digits))
    expect(formatJson(parseExact(`{"a":[${digits}]}`))).toBe(`{\n  "a": [\n    ${digits}\n  ]\n}`)
  }
})

test('strings that look like numbers or JSON stay strings', () => {
  const text = '{"a":"12","b":"x \\" 5 \\\\","c":"n1","d":"{\\"e\\": 7}","":"\\u0041\\n"}'
  expect([...(parseExact(text) as Map<string, unknown>)]).toEqual([['a', '12'], ['b', 'x " 5 \\'], ['c', 'n1'], ['d', '{"e": 7}'], ['', 'A\n']])
})

test('the order of keys and special names stay', () => {
  const text = '{"b":1,"2":null,"1":true,"__proto__":{"x":[]}}'
  expect(formatJson(parseExact(text), 0)).toBe(text)
})

test('damaged JSON is an error', () => {
  for (const text of ['', '{', '01', '[1,]', '{"a":1 2}', 'nope']) expect(() => parseExact(text), text).toThrow()
})

test('a long string does not overflow the stack', () => {
  const long = 'ab\\"'.repeat(1_000_000)
  expect((parseExact(`"${long}"`) as string).length).toBe(3_000_000)
})
