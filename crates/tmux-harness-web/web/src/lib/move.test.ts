import { expect, test } from 'vitest'
import { arranged, dropOn, planned, request, tmuxSessions } from './move'
import type { Session, TmuxWindow } from './types'

const session = (id: string, tmux: string, index: number, host = '') =>
  ({ id, host, tmuxSession: tmux, tmuxSessionName: `name${tmux}`, windowId: `@${id}`, windowIndex: index }) as Session
const window = (id: string, tmux: string, index: number, host = '') =>
  ({ id: `@${id}`, host, session: tmux, sessionName: `name${tmux}`, index }) as TmuxWindow

const a = session('a', '$0', 1)
const b = session('b', '$0', 2)
const c = session('c', '$0', 4)
const d = session('d', '$1', 0)
const all = [c, d, a, b]
const windows = [window('sh', '$0', 0), window('a', '$0', 1), window('b', '$0', 2), window('c', '$0', 4), window('d', '$1', 0), window('e', '$10', 0), window('f', 'far/$0', 0, 'far')]
const hosts = ['', 'far']
const ids = (list: Session[]) => list.map((s) => s.id).join('')
const sessions = tmuxSessions('', all, windows)

test('the tmux sessions of a host, with shells and all', () => {
  expect(sessions.map((t) => [t.id, t.windows.join()])).toEqual([['$0', '@sh,@a,@b,@c'], ['$1', '@d'], ['$10', '@e']])
  expect(tmuxSessions('far', all, windows).map((t) => t.id)).toEqual(['far/$0'])
})
test('a conversation that moved since the windows were read is where it says', () => {
  const moved = tmuxSessions('', [{ ...b, tmuxSession: '$1', windowIndex: 1 }], windows)
  expect(moved.slice(0, 2).map((t) => t.windows.join())).toEqual(['@sh,@a,@c', '@d,@b'])
})
test('cards are in tmux order, and as a move will have them', () => {
  expect(ids(arranged(all, hosts))).toBe('abcd')
  const to = (drop: Parameters<typeof planned>[1], s = a) => ids(arranged(all, hosts, planned(s, drop, sessions)))
  expect(to({ tmuxSession: '$0', after: c })).toBe('bcad')
  expect(to({ tmuxSession: '$0', before: a }, c)).toBe('cabd')
  expect(to({ tmuxSession: '$1' })).toBe('bcda')
  expect(to({ tmuxSession: '$1', before: d })).toBe('bcad')
  expect(to({ tmuxSession: '$0', index: 0 }, c)).toBe('cabd')
  expect(arranged(all, hosts, planned(a, { tmuxSession: '$1' }, sessions)).at(-1)!.tmuxSessionName).toBe('name$1')
})
test('what changes nothing is not planned', () => {
  expect(planned(a, { tmuxSession: '$0', before: b }, sessions)).toBeUndefined()
  expect(planned(b, { tmuxSession: '$0', after: a }, sessions)).toBeUndefined()
  expect(planned(a, { tmuxSession: '$0', index: 1 }, sessions)).toBeUndefined()
  expect(planned(c, { tmuxSession: '$0' }, sessions)).toBeUndefined()
  expect(planned(a, { tmuxSession: '$9' }, sessions)).toBeUndefined()
})
test('the daemon gets its own ids, and the tmux session only when it is another', () => {
  const far = session('far/x', 'far/$0', 0, 'far')
  expect(request(a, { tmuxSession: '$0', after: c })).toEqual({ after: 'c' })
  expect(JSON.stringify(request(a, { tmuxSession: '$1' }))).toBe('{"tmuxSession":"$1"}')
  expect(JSON.stringify(request(far, { tmuxSession: 'far/$2', before: session('far/y', 'far/$2', 0, 'far') }))).toBe('{"tmuxSession":"$2","before":"y"}')
  expect(JSON.stringify(request(c, { tmuxSession: '$0', index: 0 }))).toBe('{"index":0}')
})
test('held over a card, it takes that place', () => {
  const cards = arranged(all, hosts)
  expect(dropOn(cards, a, 2, true)).toEqual({ tmuxSession: '$0', after: c })
  expect(dropOn(cards, c, 0, false)).toEqual({ tmuxSession: '$0', before: a })
  expect(dropOn(cards, a, 0, true)).toBeNull()
  expect(dropOn(cards, a, 3, true)).toEqual({ tmuxSession: '$1', before: d })
  expect(dropOn(cards, a, 3, false)).toEqual({ tmuxSession: '$1', after: d })
})
test('another host takes nothing', () => {
  const cards = [a, session('far/x', 'far/$0', 0, 'far')]
  expect(dropOn(cards, a, 1, true)).toBeUndefined()
})
