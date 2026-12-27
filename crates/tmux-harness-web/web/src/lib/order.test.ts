import { expect, test } from 'vitest'
import { byRank, landing, moved, ranks } from './order'

const s = (id: string, rank?: number) => ({ id, rank })
const sorted = (all: { id: string; rank?: number }[], last: boolean) => all.toSorted((a, b) => byRank(a, b, last)).map((x) => x.id).join('')

test('one without a place comes where new ones come', () => {
  expect(sorted([s('b', 2), s('n'), s('a', -1)], false)).toBe('nab')
  expect(sorted([s('b', 2), s('n'), s('a', -1)], true)).toBe('abn')
})
test('only the moved one gets a new rank when there is room', () => {
  expect(ranks([s('a', 10), s('c', 90), s('b', 20)], 'c')).toEqual(new Map([['c', 15]]))
  expect(ranks([s('c', 90), s('a', 10)], 'c')).toEqual(new Map([['c', -1014]]))
  expect(ranks([s('a', 10), s('c')], 'c')).toEqual(new Map([['c', 1034]]))
  // 0 would take it out of the order
  expect(ranks([s('c', 90), s('a', 1024)], 'c')).toEqual(new Map([['c', -1]]))
  expect(ranks([s('a', -8), s('c'), s('b', 8)], 'c')).toEqual(new Map([['c', 1]]))
})
test('else all do', () => {
  const all = new Map([['b', 1024], ['a', 2048], ['c', 3072]])
  expect(ranks([s('b'), s('a'), s('c')], 'b')).toEqual(all)
  expect(ranks([s('b', 1), s('a'), s('c', 2)], 'a')).toEqual(all)
  expect(ranks([s('b', -1), s('a'), s('c', 1)], 'a')).toEqual(all)
})
test('a row lands where it passed the middle of others, whatever their height', () => {
  const rows = [{ top: 0, height: 40 }, { top: 40, height: 100 }, { top: 140, height: 40 }]
  expect(landing(rows, 0, 45)).toBe(0)
  expect(landing(rows, 0, 55)).toBe(1)
  expect(landing(rows, 0, 900)).toBe(2)
  expect(landing(rows, 2, -40)).toBe(2)
  expect(landing(rows, 2, -60)).toBe(1)
  expect(landing(rows, 2, -900)).toBe(0)
  expect(moved(['a', 'b', 'c'], 2, 0)).toEqual(['c', 'a', 'b'])
  expect(moved(['a', 'b', 'c'], 0, 1)).toEqual(['b', 'a', 'c'])
})
