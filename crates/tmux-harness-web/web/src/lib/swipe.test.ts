import { expect, test } from 'vitest'
import { away, cornered, direction, verdict } from './swipe'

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

/** Where the finger is when it counts as going to the side, and from which corner. */
function along(points: [number, number][]) {
  let corner = { x: points[0]![0], y: points[0]![1] }
  for (const [x, y] of points.slice(1)) {
    const now = cornered(corner, { x, y })
    if (now.side) return { x, corner: [corner.x, corner.y] }
    corner = now.corner
  }
}

test('an L from the edge opens, down or up first, or straight to the side', () => {
  expect(along([[8, 300], [9, 320], [10, 350], [12, 380], [30, 382], [70, 384]])).toEqual({ x: 30, corner: [12, 380] })
  expect(along([[8, 300], [8, 270], [10, 240], [40, 238]])).toEqual({ x: 40, corner: [10, 240] })
  expect(along([[8, 300], [30, 302]])).toEqual({ x: 30, corner: [8, 300] })
})

test('scrolling at the edge is no L', () => {
  expect(along([[20, 300], [21, 340], [24, 400], [22, 460], [28, 520]])).toBeUndefined()
  expect(along([[8, 300], [20, 330], [32, 360], [44, 390]])).toBeUndefined()
})
