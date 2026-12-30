import { expect, test } from 'vitest'
import { offered, ownAgents, withAgent } from './agents'
import type { Agent } from './types'

const models = [{ id: 'one', label: 'One' }]
const host: Agent[] = [
  { id: 'claude', kind: 'claude', label: 'Claude', color: '#d97757', command: 'claude', models, defaultModel: 'one' },
  { id: 'codex', kind: 'codex', label: 'Codex', command: 'codex' },
]

test('the list here changes, takes out and adds agents of the host', () => {
  const list = offered(host, [{ id: 'claude', label: 'Mine', color: '#112233' }, { id: 'codex', enabled: false }, { id: 'trial', command: 'antigravity --x' }])
  expect(list.map((a) => [a.id, a.label, a.kind, a.color, a.command, a.own])).toEqual([
    ['claude', 'Mine', 'claude', '#112233', 'claude', undefined],
    ['trial', 'trial', 'agy', undefined, 'antigravity --x', true],
  ])
  expect(list[0]).toMatchObject({ models, defaultModel: 'one' })
  expect(offered(host, [])).toEqual(host)
})

test('another command is said to the host, and may have a model of its own', () => {
  const [mine] = offered(host, [{ id: 'claude', command: 'claude --model two' }])
  expect(mine).toMatchObject({ own: true, command: 'claude --model two', models, defaultModel: undefined })
  // The same one as there is none
  expect(offered(host, [{ id: 'claude', command: 'claude' }])[0]!.own).toBeUndefined()
  // Of another kind it has none of its models either
  expect(offered(host, [{ id: 'claude', kind: 'codex' }])[0]).toMatchObject({ kind: 'codex', models: undefined })
})

test('one that is taken out can be seen in the settings, and put back', () => {
  const without = withAgent([], 'codex', false)
  expect(without).toEqual([{ id: 'codex', enabled: false }])
  expect(offered(host, without).map((a) => a.id)).toEqual(['claude'])
  expect(offered(host, without, true).map((a) => a.id)).toEqual(['claude', 'codex'])
  expect(withAgent(without, 'codex', true)).toEqual([])
  const named = [{ id: 'codex', label: 'C' }, { id: 'x' }]
  expect(withAgent(withAgent(named, 'codex', false), 'codex', true)).toEqual(named)
})

test('what was written by hand may be anything', () => {
  expect(ownAgents('no')).toEqual([])
  expect(ownAgents([null, 3, {}, { id: ' a ', label: 4, color: 'red', command: ' ' }, { id: 'a' }, { id: 'b', color: 'AF87FF', enabled: false, more: 1 }]))
    .toEqual([{ id: 'a' }, { id: 'b', color: '#af87ff', enabled: false }])
})

test('a character of an icon font is no logo', () => {
  const [claude, agy] = offered([{ ...host[0]!, icon: '' }, { id: 'agy', kind: 'agy', label: 'Antigravity', icon: '\u{f02ad}' }], [])
  expect([claude!.icon, agy!.icon]).toEqual([undefined, undefined])
  expect(offered(host, [{ id: 'codex', icon: 'claude' }])[1]!.icon).toBe('claude')
})
