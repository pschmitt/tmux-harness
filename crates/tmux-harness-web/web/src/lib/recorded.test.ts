import { expect, test } from 'vitest'
import { complete, day, distinct, keyOf, merge, narrowed, pieces } from './recorded'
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

test('a new search hides at once what it cannot find', () => {
  const said = { role: 'user' as const, text: '…the marmalade in the cellar' }
  const all = [
    item('a', 4, { title: 'Fix the Login page', cwd: '/src/web' }),
    item('b', 3, { title: 'Archive', match: said }),
    item('c', 2, { title: 'Login', agent: 'codex', cwd: '/src/api' }),
    item('d', 1),
  ]
  const ids = (...search: [string, string?, string?]) => narrowed(all, ...search).map((i) => i.id)
  expect(ids('')).toEqual(['a', 'b', 'c', 'd'])
  expect(ids('page LOGIN')).toEqual(['a'])
  expect(ids('login web')).toEqual(['a'])
  expect(ids(' the  marmalade ')).toEqual(['b'])
  // Messages are searched for the words as they stand
  expect(ids('cellar marmalade')).toEqual([])
  expect(ids('login', 'codex')).toEqual(['c'])
  expect(ids('', '', '/src/api')).toEqual(['c'])
  expect(narrowed(all, 'marma')[0]?.match).toEqual(said)
  expect(narrowed(all, 'archive')[0]).not.toHaveProperty('match')
})

test('a list of several hosts goes as far down as all of them have told', () => {
  const all = [item('a', 9, { host: 'x' }), item('b', 7, { host: 'y' }), item('c', 5, { host: 'x' }), item('d', 1, { host: 'y' })]
  const ids = (next: [string, number][]) => complete(all, new Map(next)).map((i) => i.id)
  expect(ids([])).toEqual(['a', 'b', 'c', 'd'])
  expect(ids([['x', 5]])).toEqual(['a', 'b', 'c'])
  expect(ids([['x', 5], ['y', 7]])).toEqual(['a', 'b'])
})

test('a conversation that several hosts know is listed once', () => {
  const ids = (...all: Recorded[]) => distinct(all).map((i) => i.host)
  const on = (host: string, more: Partial<Recorded> = {}) => item('a', 1, { host, ...more })
  expect(keyOf(on('x'))).not.toBe(keyOf(on('y')))
  expect(ids(on('x', { movedTo: 'y' }), on('y'))).toEqual(['y'])
  expect(ids(on('x', { remote: true }), on('y'), on('z', { remote: true }))).toEqual(['y'])
  expect(ids(on('x', { remote: true }), on('z', { remote: true }))).toEqual(['x'])
  // Its new host does not answer
  expect(ids(on('x', { movedTo: 'y' }))).toEqual(['x'])
  // Two of the same id that both live on are two
  expect(ids(on('x'), on('y'))).toEqual(['x', 'y'])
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
