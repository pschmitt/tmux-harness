import { expect, test } from 'vitest'
import { textSizeOf } from './pinch'

test('the size of the text goes in steps, and has its limits', () => {
  expect(textSizeOf(100)).toBe(100)
  expect(textSizeOf(112)).toBe(110)
  expect(textSizeOf(113)).toBe(115)
  expect(textSizeOf(400)).toBe(150)
  expect(textSizeOf(10)).toBe(75)
  expect(textSizeOf(NaN)).toBe(100)
})
