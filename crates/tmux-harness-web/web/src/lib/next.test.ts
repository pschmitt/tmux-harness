import { expect, test } from 'vitest'
import { nextAsking, othersAsking } from './next'
import type { Session } from './types'

const s = (id: string, state: string, since: number) => ({ id, state, since }) as Session
const all = [s('a', 'waiting', 30), s('b', 'working', 1), s('c', 'waiting', 10), s('d', 'waiting', 20), s('e', 'error', 5)]

test('the longest waiting is first, and each is reached', () => {
  expect(othersAsking(all, 'b').map((x) => x.id)).toEqual(['c', 'd', 'a'])
  expect(nextAsking(all, 'b')?.id).toBe('c')
  expect(nextAsking(all, 'c')?.id).toBe('d')
  expect(nextAsking(all, 'd')?.id).toBe('a')
  expect(nextAsking(all, 'a')?.id).toBe('c')
})

test('the open one is never the next', () => {
  expect(nextAsking([s('a', 'waiting', 1)], 'a')).toBeUndefined()
  expect(nextAsking([s('b', 'working', 1)], 'b')).toBeUndefined()
  expect(othersAsking([s('a', 'waiting', 1)], 'a')).toEqual([])
})
