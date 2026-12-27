import { expect, test } from 'vitest'
import { counts, cropped, gripAt, head, savedAs } from './annotate'

const box = { x: 100, y: 100, w: 200, h: 100 }

test('a finger near a side has that side, inside it has all of it', () => {
  expect(gripAt(box, [95, 105], 20)).toEqual([-1, -1])
  expect(gripAt(box, [305, 150], 20)).toEqual([1, 0])
  expect(gripAt(box, [200, 150], 20)).toEqual([0, 0])
  expect(gripAt(box, [340, 150], 20)).toBeUndefined()
  // One smaller than two reaches can still be made larger
  expect(gripAt({ x: 0, y: 0, w: 20, h: 20 }, [18, 2], 20)).toEqual([1, -1])
})

test('a crop stays in the image and does not vanish', () => {
  const all = [400, 300] as const
  expect(cropped(box, [-1, -1], [-150, 20], all, 32)).toEqual({ x: 0, y: 120, w: 300, h: 80 })
  expect(cropped(box, [1, 0], [500, 50], all, 32)).toEqual({ x: 100, y: 100, w: 300, h: 100 })
  expect(cropped(box, [1, 1], [-500, -500], all, 32)).toEqual({ x: 100, y: 100, w: 32, h: 32 })
  expect(cropped(box, [-1, 0], [500, 0], all, 32)).toEqual({ x: 268, y: 100, w: 32, h: 100 })
  expect(cropped(box, [0, 0], [500, -500], all, 32)).toEqual({ x: 200, y: 0, w: 200, h: 100 })
})

test('the head of an arrow is behind its tip, and no longer than it', () => {
  const [a, b] = head([0, 0], [100, 0], 4)
  expect(a[0]).toBeCloseTo(b[0])
  expect(a[0]).toBeLessThan(100)
  expect(a[1]).toBeCloseTo(-b[1])
  expect(head([0, 0], [5, 0], 4)[0]![0]).toBeGreaterThanOrEqual(0)
})

test('a tap leaves a dot of the pen, but no arrow', () => {
  const mark = { colour: '', width: 4, points: [[5, 5]] as const as any }
  expect(counts({ ...mark, kind: 'draw' })).toBe(true)
  expect(counts({ ...mark, kind: 'arrow' })).toBe(false)
})

test('a format the browser cannot write becomes a PNG', () => {
  expect(savedAs('a.jpg', 'image/jpeg')).toEqual({ name: 'a.jpg', type: 'image/jpeg' })
  expect(savedAs('a.b.gif', 'image/gif')).toEqual({ name: 'a.b.png', type: 'image/png' })
})
