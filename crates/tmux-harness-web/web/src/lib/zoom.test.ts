import { expect, test } from 'vitest'
import { fit, held, zoomed } from './zoom'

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
