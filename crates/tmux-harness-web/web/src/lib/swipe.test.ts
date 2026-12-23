import { expect, test } from 'vitest'
import { away, direction, verdict } from './swipe'

test('far or quick goes on, the rest comes back', () => {
  expect(verdict(-120, 900)).toBe(1)
  expect(verdict(120, 900)).toBe(-1)
  expect(verdict(-60, 100)).toBe(1)
  expect(verdict(-60, 600)).toBe(0)
  expect(verdict(-20, 10)).toBe(0)
})

test('scrolling goes first', () => {
  expect(direction(5, 5)).toBeUndefined()
  expect(direction(30, 20)).toBe('other')
  expect(direction(-30, 10)).toBe('side')
  expect(direction(2, 40)).toBe('other')
})

test('closing takes a longer swipe than going to the next conversation', () => {
  expect(away(-100, 900, 366)).toBe(0)
  expect(away(-140, 900, 366)).toBe(1)
  expect(away(140, 900, 366)).toBe(-1)
  expect(away(-90, 100, 366)).toBe(1)
  expect(away(-60, 40, 366)).toBe(0)
  // A narrow card
  expect(away(-100, 900, 200)).toBe(0)
})
