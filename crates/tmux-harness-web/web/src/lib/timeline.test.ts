import { describe, expect, it } from 'vitest'
import { ago, blocks, merge, samePrompt, shortPath, workSummary, lasting, matches } from './timeline'
import type { Item } from './types'

const user = (id: string, text = id): Item => ({ kind: 'user', id, text })
const tool = (id: string, status: 'running' | 'ok' | 'error' = 'ok'): Item =>
  ({ kind: 'tool_call', id, name: 'Bash', summary: 'ls', status })

describe('timeline', () => {
  it('changes items in place and appends new ones', () => {
    const before = [user('a'), tool('b', 'running')]
    const after = merge(before, [tool('b'), user('c')])
    expect(after.map((i) => i.id)).toEqual(['a', 'b', 'c'])
    expect(after[1]).toMatchObject({ status: 'ok' })
    expect(before[1]).toMatchObject({ status: 'running' })
  })

  it('groups the work between messages and drops empty thoughts', () => {
    const items = [user('a'), tool('b'), { kind: 'thinking', id: 't', text: ' ' } as Item, tool('c', 'error'), user('d')]
    const list = blocks(items)
    expect(list.map((b) => b.type)).toEqual(['item', 'work', 'item'])
    const work = list[1]!
    expect(work.type === 'work' && workSummary(work.items)).toBe('2 tool calls, 1 failed')
  })

  it('formats', () => {
    expect(samePrompt('a  b\n', 'a b')).toBe(true)
    expect(ago(0, 7200)).toBe('2 h')
    expect(shortPath('/home/me/src')).toBe('~/src')
    expect(shortPath('/homework/x')).toBe('/homework/x')
  })
})

it('the palette finds words in any order and prefers their starts', () => {
  expect(matches('Fix login test', 'test fix')).toBeDefined()
  expect(matches('Fix login test', 'deploy')).toBeUndefined()
  expect(matches('New conversation', 'new')!).toBeLessThan(matches('Renew certificate', 'new')!)
})

it('a running time reads naturally', () => {
  expect([5, 134, 3720].map(lasting)).toEqual(['5 s', '2 min 14 s', '1 h 2 min'])
})
