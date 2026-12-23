import { expect, test } from 'vitest'
import { day, merge, pieces } from './recorded'
import type { Recorded } from './types'

const item = (id: string, updatedAt: number, more: Partial<Recorded> = {}): Recorded => ({ agent: 'claude', id, updatedAt, ...more })

test('two lists are one, the latest first', () => {
  const found = { role: 'user' as const, text: 'here' }
  const all = merge([item('a', 3), item('b', 1)], [item('c', 2), item('b', 1, { match: found })])
  expect(all.map((i) => i.id)).toEqual(['a', 'c', 'b'])
  expect(all[2]?.match).toEqual(found)
})

test('the same id of another agent is another conversation', () => {
  expect(merge([item('a', 3)], [item('a', 3, { agent: 'codex' })])).toHaveLength(2)
})

test('what was searched for is marked', () => {
  expect(pieces('Fix the Login page', 'login')).toEqual(['Fix the ', 'Login', ' page'])
  expect(pieces('the login of the page', 'the login')).toEqual(['', 'the login', ' of the page'])
  expect(pieces('page and login', 'login page')).toEqual(['', 'page', ' and ', 'login', ''])
  expect(pieces('a (b) c', '(b)')).toEqual(['a ', '(b)', ' c'])
  expect(pieces('as it is', ' ')).toEqual(['as it is'])
})

test('days go by the calendar', () => {
  const now = new Date(2026, 11, 23, 0, 30)
  const on = (d: Date) => day(d.getTime() / 1000, now)
  expect(on(new Date(2026, 11, 23, 0, 5))).toBe('Today')
  expect(on(new Date(2026, 11, 22, 23, 50))).toBe('Yesterday')
  expect(on(new Date(2026, 11, 17))).toBe('The last seven days')
  expect(on(new Date(2026, 11, 1))).toBe('The last month')
  expect(on(new Date(2026, 9, 1))).toBe('Older')
})
