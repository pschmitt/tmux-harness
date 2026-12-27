import { expect, test } from 'vitest'
import { lineStart } from './readline'

test('Ctrl U goes to the start of the line, then over the line break', () => {
  expect(lineStart('one two', 7)).toBe(0)
  expect(lineStart('one two', 3)).toBe(0)
  expect(lineStart('one\ntwo', 7)).toBe(4)
  expect(lineStart('one\ntwo', 4)).toBe(3)
  expect(lineStart('one\ntwo', 3)).toBe(0)
  expect(lineStart('one\ntwo', 0)).toBe(0)
  expect(lineStart('\n', 0)).toBe(0)
  expect(lineStart('', 0)).toBe(0)
  // A selection goes with it
  expect(lineStart('one\ntwo', 5, 7)).toBe(4)
  expect(lineStart('one\ntwo', 4, 7)).toBe(4)
})
