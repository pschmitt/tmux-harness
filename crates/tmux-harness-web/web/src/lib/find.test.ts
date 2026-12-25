import { expect, test } from 'vitest'
import { hits, pattern } from './find'
import type { Item } from './types'

const plain = (markdown: string) => markdown.replace(/[*`]/g, '')
const items: Item[] = [
  { id: 'u', kind: 'user', text: 'Fix the login.\nThe LOGIN page' },
  { id: 't', kind: 'thinking', text: ' ' },
  { id: 'b', kind: 'tool_call', name: 'Bash', summary: 'Bash: Test the login', status: 'ok', input: '{"command":"cargo test login"}', output: 'login ok' },
  { id: 'd', kind: 'diff', path: '/home/me/login/src/a.rs', diff: '+login', status: 'ok' },
  { id: 'a', kind: 'assistant', markdown: 'The **login** works' },
]

test('matches are counted from the oldest, also in what is folded', () => {
  const found = hits(items, 'login', plain)
  expect(found.map((h) => h.id)).toEqual(['u', 'u', 'b', 'b', 'b', 'd', 'd', 'a'])
  expect(found.filter((h) => h.id === 'b').map((h) => [h.nth, h.inside])).toEqual([[0, false], [1, true], [2, true]])
  // The folder is gone once the diff is unfolded, so the diff's own match is its first
  expect(found.filter((h) => h.id === 'd').map((h) => [h.nth, h.inside])).toEqual([[0, false], [0, true]])
  expect(new Set(found.map((h) => h.key)).size).toBe(found.length)
})

test('words go together over a line break and markup, and signs are only signs', () => {
  expect(hits(items, 'login. the', plain)).toHaveLength(1)
  expect(hits(items, 'the login works', plain).map((h) => h.id)).toEqual(['a'])
  expect(hits(items, 'log.n', plain)).toEqual([])
  expect(hits(items, '  ', plain)).toEqual([])
  expect('a (b)/c-d'.match(pattern('(b)/c-d')!)?.[0]).toBe('(b)/c-d')
})

test('an item that changed is looked through again', () => {
  const [first] = items
  expect(hits([first!], 'page', plain)).toHaveLength(1)
  expect(hits([{ ...first!, text: 'gone' } as Item], 'page', plain)).toEqual([])
})
