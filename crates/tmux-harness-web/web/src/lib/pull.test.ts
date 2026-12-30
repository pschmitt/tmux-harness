import { expect, test } from 'vitest'
import { follows, reach, READY } from './pull'
import { verdict } from './swipe'

test('between quoting and the other conversation there is room on every screen', () => {
  for (const width of [320, 390, 800, 1400]) {
    expect(reach(width)).toBeGreaterThan(READY + 60)
    expect(reach(width)).toBeLessThan(width * 0.6)
    // What goes further than that is far enough for a swipe
    expect(verdict(reach(width), Infinity)).toBe(-1)
  }
})

test('a message gets heavier once it is far enough', () => {
  expect(follows(30)).toBe(30)
  expect(follows(READY)).toBe(READY)
  expect(follows(reach(390))).toBeLessThan(90)
})
