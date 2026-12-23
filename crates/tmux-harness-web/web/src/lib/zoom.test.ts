import { expect, test } from 'vitest'
import { closer, fit, held, paired, strays, zoomed } from './zoom'

test('what is under the pointer stays there', () => {
  const view = zoomed(zoomed(fit, 2, 100, 50, 8), 1.5, -40, 10, 8)
  // The point of the image at -40, 10 before the second step
  const before = zoomed(fit, 2, 100, 50, 8)
  const point = [(-40 - before.x) / before.scale, (10 - before.y) / before.scale]
  expect(point[0]! * view.scale + view.x).toBeCloseTo(-40)
  expect(point[1]! * view.scale + view.y).toBeCloseTo(10)
})

test('stays between all of it and the most', () => {
  expect(zoomed(fit, 0.5, 30, 30, 8)).toEqual(fit)
  expect(zoomed(fit, 100, 0, 0, 8).scale).toBe(8)
})

test('cannot be pushed out of the room', () => {
  expect(held({ scale: 2, x: 900, y: -900 }, [400, 100], [500, 300])).toEqual({ scale: 2, x: 150, y: 0 })
})

test('two taps are one double tap when they are close in time and place', () => {
  const first = { at: 1000, x: 100, y: 100 }
  expect(paired(undefined, first)).toBe(false)
  expect(paired(first, { at: 1250, x: 118, y: 92 })).toBe(true)
  expect(paired(first, { at: 1500, x: 100, y: 100 })).toBe(false)
  expect(paired(first, { at: 1200, x: 180, y: 100 })).toBe(false)
})

test('a finger may tremble', () => {
  const from = { at: 0, x: 50, y: 50 }
  expect(strays(from, { at: 9, x: 57, y: 44 }, true)).toBe(false)
  expect(strays(from, { at: 9, x: 57, y: 44 }, false)).toBe(true)
  expect(strays(from, { at: 9, x: 50, y: 70 }, true)).toBe(true)
})

test('a double tap goes to the real size, and on a touch screen never only a little', () => {
  expect(closer(0.16, true)).toBeCloseTo(6.25)
  expect(closer(0.7, true)).toBe(2.5)
  expect(closer(0.5, false)).toBe(2)
  expect(closer(1, false)).toBe(2.5)
})
